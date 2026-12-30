// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes the Microphone section of the menu bar panel, and does what its buttons ask for.
//!
//! Only one Space hears the microphone at a time, and only after the user said yes in this section.
//! The engine decides who hears and who has to ask (`crates/engine/src/microphone.rs`). This file
//! puts that into rows and buttons for the Mac to draw.
//!
//! How it works:
//! 1. [`MicLook::read`] takes what the engine knows, together with the microphones the Mac has.
//! 2. [`section`] makes the rows: the Space that listens now, the question if there is one, and
//!    each Space that wants to hear and can't. The choice of the microphone is a row of its own,
//!    under Sound.
//! 3. [`pressed`] does what a button stands for, on another thread.
//!
//! Where it fits:
//! - Called by the menu bar panel: `menubar/look.rs` reads, `menubar/panel.rs` draws, and
//!   `menubar/mod.rs` passes on the presses.
//! - The presses go to the desktop crate (`crates/desktop-macos/src/listening.rs`), which also
//!   updates the panel and the Spaces' windows.
//! - Only the separate program `sealedoff-listen` opens the microphone.

use sealedoff_desktop_macos::listening::went;
use sealedoff_desktop_macos::{Desktop, Strings};
use sealedoff_engine::microphone::{Chosen, ListeningNow, Muted, Question, Unheard};
use sealedoff_engine::SpaceManager;
use sealedoff_listen_macos::Microphone;
use sealedoff_platform_macos::tomac::{self, DeviceButton, DeviceRow};
use std::sync::Arc;
use std::time::Duration;

/// The page of the Mac's System Settings where the user lets SealedOff use the microphone.
const SETTINGS: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";

/// Returns the microphones the Mac has now, with the Mac's own choice first.
///
/// This asks the Mac, so it must not be called while the engine's lock is held. A UI test gives
/// made-up ones.
pub(crate) fn there() -> Vec<Microphone> {
    crate::journeys::microphones().unwrap_or_else(sealedoff_listen_macos::microphones)
}

/// A Space with an app that wants to hear the microphone and can't, and the reason.
pub(crate) struct Deaf {
    pub id: String,
    pub name: String,
    pub why: Unheard,
}

/// Everything the section is made from.
#[derive(Default)]
pub(crate) struct MicLook {
    /// Whether SealedOff can listen at all. If not, there is no section.
    pub can: bool,
    /// The microphones the Mac has, its own choice first.
    pub there: Vec<Microphone>,
    /// The microphone the user chose, if it is not simply the Mac's.
    pub chosen: Option<Chosen>,
    /// The question whether a Space may listen, while it is open.
    pub question: Option<Question>,
    /// The Space that listens now.
    pub now: Option<ListeningNow>,
    /// The Spaces that want to hear and can't.
    pub deaf: Vec<Deaf>,
    /// Whether the Mac refuses SealedOff the microphone.
    pub refused: bool,
    /// Whether the microphone was never opened before, so that the Mac will ask a question of its
    /// own.
    pub first: bool,
    /// The name of every open Space, by its id.
    pub names: std::collections::HashMap<String, String>,
}

impl MicLook {
    /// Reads what the engine knows about the microphone now. `there` are the microphones the Mac
    /// has.
    pub(crate) fn read(m: &SpaceManager, there: Vec<Microphone>) -> Self {
        let name = |id: &str| m.space(id).map(|r| r.name.clone()).unwrap_or_default();
        let running = m.running_ids();
        MicLook {
            can: true,
            there,
            chosen: m.microphone_chosen().cloned(),
            question: m.microphone_question(),
            now: m.listening_now(),
            deaf: running
                .iter()
                .filter_map(|id| {
                    Some(Deaf {
                        why: m.unheard(id)?,
                        name: name(id),
                        id: id.clone(),
                    })
                })
                .collect(),
            refused: m.microphone_refused_by_mac(),
            first: !m.microphone_opened(),
            names: running.iter().map(|id| (id.clone(), name(id))).collect(),
        }
    }

    /// Returns the name of Space `id`, or an empty text if it is not open.
    fn name(&self, id: &str) -> &str {
        self.names.get(id).map_or("", String::as_str)
    }

    /// Returns the microphone that would be used now: the chosen one if it is there, otherwise the
    /// Mac's.
    pub(crate) fn using(&self) -> Option<&Microphone> {
        let chosen = self.chosen.as_ref();
        self.there
            .iter()
            .find(|m| chosen.is_some_and(|c| c.id == m.id))
            .or(self.there.first())
    }
}

/// Returns a button that can be pressed.
fn button(key: String, title: String) -> DeviceButton {
    DeviceButton {
        key,
        title,
        enabled: true,
    }
}

/// Returns how long something has lasted, as a phone call shows it: 0:12 or 1:02:03.
fn clock(d: Duration) -> String {
    let s = d.as_secs();
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

/// Returns the row of the Space that listens now, with *Mute* or *Unmute*, and *Stop*.
fn listening(l: &MicLook, n: &ListeningNow, t: &Strings) -> DeviceRow {
    let name = l.name(&n.space).to_string();
    let with = [("name", name.as_str())];
    let mic = l.using().map(|m| m.name.clone()).unwrap_or_default();
    let mut r = DeviceRow {
        id: "now".into(),
        name: t.t("mic.on", &with),
        ..Default::default()
    };
    let stop = button("mic:stop".into(), t.t("mic.stop", &[]));
    // After the microphone went away or could not be opened, Unmute names the one it would use now,
    // because that may be another. With no microphone there is no Unmute.
    let unmute = match (mic.is_empty(), went(n) || n.muted == Some(Muted::Failed)) {
        (true, _) => None,
        (_, true) => Some(t.t("mic.unmuteWith", &[("mic", &mic)])),
        _ => Some(t.t("mic.unmute", &[])),
    };
    let unmute = unmute.map(|title| button("mic:unmute".into(), title));
    match n.muted {
        None => {
            // The Space hears: for how long, and with which microphone.
            r.sub = t.t(
                if n.paused {
                    "mic.paused"
                } else {
                    "mic.on.with"
                },
                &[("time", &clock(n.since.elapsed())), ("mic", &mic)],
            );
            r.buttons = vec![button("mic:mute".into(), t.t("mic.mute", &[])), stop];
            if n.others_quiet {
                r.body = vec![t.t("mic.othersQuiet", &with)];
                if n.may_keep_playing {
                    r.buttons
                        .push(button("mic:keep".into(), t.t("mic.keepPlaying", &[])));
                }
            }
        }
        Some(why) => {
            // The Space is let listen, but hears nothing: the row says why.
            r.name = t.t(
                match why {
                    Muted::ByOwner => "mic.muted",
                    Muted::Gone => "mic.gone",
                    Muted::Failed => "mic.failed",
                },
                &[],
            );
            r.body = vec![t.t("mic.muted.body", &with)];
            r.buttons = unmute.into_iter().chain([stop]).collect();
        }
    }
    r
}

/// Returns the row with the question whether a Space may listen. It says everything that a yes
/// would do.
fn question(l: &MicLook, q: &Question, t: &Strings) -> DeviceRow {
    let name = l.name(&q.space).to_string();
    let with = [("name", name.as_str())];
    let mut body = vec![t.t("mic.ask.body", &with)];
    let mut yes = t.t("mic.yes", &with);
    let mut title = "mic.ask";
    // Another Space listens now, and a yes would stop it.
    if let Some(other) = &q.instead_of {
        let both = [("name", name.as_str()), ("other", l.name(other))];
        title = "mic.ask.instead";
        body.push(t.t("mic.ask.stops", &both));
        yes = t.t("mic.yes.instead", &both);
    }
    // Other open Spaces would go silent, so that the microphone does not pick up their sound.
    let quiet: Vec<String> = q.quiets.iter().map(|id| l.name(id).to_string()).collect();
    if !quiet.is_empty() {
        let names = crate::engine::and_list(t, &quiet);
        let n = quiet.len() as u64;
        body.push(t.plural("mic.ask.quiet", n, &[("names", &names)]));
    }
    if q.voice_tells {
        body.push(t.t("mic.ask.voice", &[]));
    }
    if l.first {
        body.push(t.t("mic.ask.first", &[]));
    }
    DeviceRow {
        id: "ask".into(),
        name: t.t(title, &with),
        body,
        buttons: vec![
            button(format!("mic:yes:{}", q.number), yes),
            button(format!("mic:no:{}", q.number), t.t("mic.no", &[])),
        ],
        ..Default::default()
    }
}

/// Returns the row that says which microphone is used. With `choosing`, after *Change…* was
/// pressed, it is the list to choose from.
fn picker(l: &MicLook, choosing: bool, t: &Strings) -> DeviceRow {
    let mut r = DeviceRow {
        id: "which".into(),
        ..Default::default()
    };
    if l.refused {
        r.name = t.t("mic.refused", &[]);
        r.sub = t.t("mic.refused.how", &[]);
        r.buttons = vec![button("mic:settings".into(), t.t("mic.openSettings", &[]))];
        return r;
    }
    let Some(using) = l.using() else {
        r.name = t.t("mic.none", &[]);
        r.sub = t.t("mic.none.how", &[]);
        return r;
    };
    r.name = using.name.clone();
    // Whether this is the Mac's own choice, the user's, or a stand-in for the user's while that is
    // unplugged.
    r.sub = match &l.chosen {
        None => t.t("mic.sameAsMac", &[]),
        Some(c) if c.id != using.id => t.t("mic.missing", &[("mic", &c.name)]),
        Some(_) => t.t("mic.chosen", &[]),
    };
    if !choosing {
        r.buttons = vec![button("mic:pick".into(), t.t("mic.change", &[]))];
        return r;
    }
    r.list = true;
    r.buttons = vec![button("mic:use".into(), t.t("mic.sameAsMac", &[]))];
    r.buttons.extend(
        l.there
            .iter()
            .map(|m| button(format!("mic:use:{}", m.id), m.name.clone())),
    );
    r
}

/// Returns the panel's Microphone section. `choosing` means that the list of microphones is open.
pub(crate) fn section(l: &MicLook, choosing: bool, t: &Strings) -> tomac::Microphone {
    if !l.can {
        return Default::default();
    }
    let mut rows = Vec::new();
    rows.extend(l.now.as_ref().map(|n| listening(l, n, t)));
    let ask = l.question.as_ref().map(|q| question(l, q, t));
    // What is read aloud when the section changes: the question, or else who is listening.
    let say = ask
        .iter()
        .flat_map(|r: &DeviceRow| std::iter::once(&r.name).chain(&r.body))
        .chain(
            rows.iter()
                .filter(|_| ask.is_none())
                .map(|r: &DeviceRow| &r.name),
        )
        .cloned()
        .reduce(|a, b| t.t("list.sentences", &[("a", &a), ("b", &b)]))
        .unwrap_or_default();
    rows.extend(ask);
    // Each Space that can't hear has one button: to be asked again, or to open its settings.
    for d in &l.deaf {
        let with = [("name", d.name.as_str())];
        let (name, key, title) = match d.why {
            Unheard::Refused => ("mic.unheard", format!("mic:ask:{}", d.id), "mic.let"),
            Unheard::Blocked => ("mic.blocked", format!("settings:{}", d.id), "mic.change"),
        };
        rows.push(DeviceRow {
            id: d.id.clone(),
            name: t.t(name, &with),
            buttons: vec![button(key, t.t(title, &with))],
            ..Default::default()
        });
    }
    tomac::Microphone {
        title: t.t("mic.title", &[]),
        rows,
        asks: l.question.as_ref().map(|q| q.number),
        say,
        // The choice of the microphone is one line under Sound. Who hears it is shown further up in
        // the panel.
        picker: Some(picker(l, choosing, t)),
    }
}

/// Does what a button of the section stands for. Returns at once.
///
/// `about` is the button's key without `mic:`. `using` is the microphone the panel showed as used
/// when the button was pressed, and `shown` are all those it listed.
pub(crate) fn pressed(
    d: Arc<Desktop>,
    about: &str,
    using: Option<Microphone>,
    shown: &[Microphone],
) {
    let (verb, rest) = about.split_once(':').unwrap_or((about, ""));
    let (verb, rest) = (verb.to_string(), rest.to_string());
    let chosen = shown.iter().find(|m| m.id == rest).cloned();
    let usual = shown.first().cloned();
    std::thread::spawn(move || {
        let using = using.map(|m| m.id);
        match verb.as_str() {
            "yes" => {
                if let Ok(n) = rest.parse() {
                    d.microphone_yes(n, using);
                }
            }
            "no" => {
                if let Ok(n) = rest.parse() {
                    d.microphone_not_now(n);
                }
            }
            "ask" => d.microphone_ask(&rest),
            "stop" => d.stop_listening(),
            "mute" => d.mute_me(true, None),
            "unmute" => d.mute_me(false, using),
            "keep" => {
                d.keep_playing();
            }
            "use" => {
                // The microphone has gone since the list was drawn, so nothing is chosen.
                if !rest.is_empty() && chosen.is_none() {
                    return;
                }
                let id = chosen.as_ref().or(usual.as_ref()).map(|m| m.id.clone());
                let chosen = chosen.map(|m| Chosen {
                    id: m.id,
                    name: m.name,
                });
                if let Err(e) = d.choose_microphone(chosen, id) {
                    crate::engine::explain(e.into()).tell();
                }
            }
            "settings" => {
                let _ = sealedoff_platform_macos::files::open([SETTINGS]);
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Returns a Mac with two microphones and two open Spaces, where nobody listens.
    fn look() -> MicLook {
        let mic = |id: &str, name: &str| Microphone {
            id: id.into(),
            name: name.into(),
        };
        MicLook {
            can: true,
            there: vec![
                mic("mac", "MacBook microphone"),
                mic("desk", "Desk microphone"),
            ],
            names: [("work", "Work"), ("personal", "Personal")]
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .into(),
            ..Default::default()
        }
    }

    /// Returns the plainest question, for Space `space`.
    fn asks(space: &str) -> Question {
        Question {
            space: space.into(),
            number: 7,
            instead_of: None,
            quiets: Vec::new(),
            voice_tells: false,
        }
    }

    /// Returns that Space `space` listens and hears.
    fn hears(space: &str) -> ListeningNow {
        ListeningNow {
            space: space.into(),
            since: Instant::now(),
            open: true,
            muted: None,
            paused: false,
            others_quiet: false,
            may_keep_playing: true,
        }
    }

    /// Returns the keys of a row's buttons.
    fn keys(r: &DeviceRow) -> Vec<&str> {
        r.buttons.iter().map(|b| b.key.as_str()).collect()
    }

    /// The question names the other Space, those that go silent, what a voice gives away, and the
    /// Mac's own question. The Space that listens now stays above it.
    #[test]
    fn the_question_says_everything_a_yes_does() {
        let t = Strings::load();
        let mut l = look();
        l.question = Some(asks("work"));
        let p = section(&l, false, &t);
        assert_eq!(p.asks, Some(7));
        assert_eq!(p.rows[0].name, "Let Work hear you?");
        assert_eq!(p.rows[0].body.len(), 1);
        assert_eq!(keys(&p.rows[0]), ["mic:yes:7", "mic:no:7"]);
        l.first = true;
        l.now = Some(hears("work"));
        l.question = Some(Question {
            instead_of: Some("work".into()),
            quiets: vec!["work".into()],
            voice_tells: true,
            ..asks("personal")
        });
        let p = section(&l, false, &t);
        assert_eq!(
            p.rows[0].name, "Work is listening",
            "who hears now stays on top"
        );
        assert_eq!(p.rows[1].name, "Let Personal hear you instead?");
        assert_eq!(p.rows[1].body.len(), 5);
        assert_eq!(p.rows[1].buttons[0].title, "Stop Work, let Personal listen");
        assert!(p.say.starts_with("Let Personal hear you instead?"));
        // No key is shown for want of its words, and the name is filled in everywhere.
        let all = serde_json::to_string(&p.rows).unwrap();
        assert!(!all.contains('{') || !all.contains("{name}"), "{all}");
        assert!(!all.contains("\"mic."), "{all}");
    }

    /// A row says why the Space is muted. Unmute names the microphone if the last one has gone.
    #[test]
    fn muted_says_who_did_it_and_unmute_names_the_microphone_when_it_is_another() {
        let t = Strings::load();
        let mut l = look();
        l.now = Some(ListeningNow {
            muted: Some(Muted::ByOwner),
            ..hears("work")
        });
        let r = &section(&l, false, &t).rows[0];
        assert_eq!(r.name, "Muted by SealedOff");
        assert_eq!(r.buttons[0].title, "Unmute");
        l.now.as_mut().unwrap().muted = Some(Muted::Gone);
        let r = &section(&l, false, &t).rows[0];
        assert_eq!(r.buttons[0].title, "Unmute with MacBook microphone");
        // With no microphone left there is no Unmute.
        l.there.clear();
        assert_eq!(keys(&section(&l, false, &t).rows[0]), ["mic:stop"]);
    }

    /// While the chosen microphone is unplugged, the Mac's is used and the row names the missing
    /// one.
    #[test]
    fn a_chosen_microphone_that_is_missing_is_said_and_the_macs_is_used() {
        let t = Strings::load();
        let mut l = look();
        let row = |l: &MicLook, open| section(l, open, &t).picker.unwrap();
        assert_eq!(row(&l, false).name, "MacBook microphone");
        l.chosen = Some(Chosen {
            id: "desk".into(),
            name: "Desk microphone".into(),
        });
        assert_eq!(row(&l, false).name, "Desk microphone");
        assert_eq!(
            keys(&row(&l, true)),
            ["mic:use", "mic:use:mac", "mic:use:desk"]
        );
        l.there.pop();
        let r = row(&l, false);
        assert_eq!(r.name, "MacBook microphone");
        assert!(r.sub.contains("Desk microphone"), "{}", r.sub);
        l.refused = true;
        assert_eq!(keys(&row(&l, false)), ["mic:settings"]);
    }

    /// A Space that can't hear has a button: to be asked again, or to its settings if it is blocked
    /// there.
    #[test]
    fn who_wants_to_hear_and_cant_has_a_way_out() {
        let t = Strings::load();
        let mut l = look();
        let deaf = |id: &str, why| Deaf {
            id: id.into(),
            name: id.into(),
            why,
        };
        l.deaf = vec![
            deaf("work", Unheard::Refused),
            deaf("money", Unheard::Blocked),
        ];
        let p = section(&l, false, &t);
        assert_eq!(keys(&p.rows[0]), ["mic:ask:work"]);
        assert_eq!(keys(&p.rows[1]), ["settings:money"]);
    }

    /// A length has hours only when it lasts an hour or more.
    #[test]
    fn a_call_s_length() {
        let c = |s| clock(Duration::from_secs(s));
        assert_eq!([c(12), c(754), c(3723)], ["0:12", "12:34", "1:02:03"]);
    }
}
