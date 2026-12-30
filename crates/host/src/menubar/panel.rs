// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes the menu bar panel from what there is to show.
//!
//! Everything here is a plain function: what was read from the engine and the monitor comes in as a
//! [`Look`], what the panel remembers as a [`State`], and out comes the [`Panel`] that the Mac
//! draws. Nothing here touches the engine or the Mac, so the tests below can check every state of
//! the panel.
//!
//! How it works:
//! 1. [`panel`] puts the whole panel together: the rows, the *Start* button, the sound switch, and
//!    the question that *Quit* asks.
//! 2. Each kind of row has a function of its own, built on [`base_row`]: an open Space, one that is
//!    starting or stopping, a stopped one, all throwaways together, and a connected assistant.
//! 3. [`waits`] changes a panel that was shown before, for the time when the engine is busy.
//!
//! Where it fits:
//! - Called by `mod.rs` each time the open panel is read; `look.rs` makes the [`Look`].
//! - The rows for USB devices and the microphone come from `../devices.rs` and `../microphone.rs`.
//! - Every button has a key such as `open:work`, which `mod.rs` acts on when it is pressed.

use super::look::{AllSound, Line, Look};
use super::{State, THROWAWAYS};
use crate::engine::and_list;
use sealedoff_desktop_macos::sound::{heard, speaker, speaker_does};
use sealedoff_desktop_macos::{sf_symbol, Strings};
use sealedoff_engine::look::{Color, Symbol};
use sealedoff_engine::sound::SoundNow;
use sealedoff_platform_macos::tomac::{
    shade, Ask, DeviceButton, DeviceRow, Foot, Panel, Row, RowMore, RowSound, RowWindow, Running,
    SoundAll, Start, Today,
};
use std::collections::HashSet;

/// The most windows that a row opened in place names.
pub(super) const WINDOWS: usize = 6;

/// Returns the light and the dark shade of the Space colour named `key`, or graphite if there is no
/// such colour.
pub(super) fn shades(key: &str) -> ([f64; 3], [f64; 3]) {
    let c = Color::ALL
        .into_iter()
        .find(|c| c.key() == key)
        .unwrap_or(Color::Graphite);
    (shade(c.light()), shade(c.dark()))
}

/// Returns a speed in words, such as *1.2 MB/s*.
pub(super) fn rate(t: &Strings, bytes: u64) -> String {
    t.t("size.rate", &[("size", &t.size(bytes))])
}

/// Fills in the words that the panel always shows.
pub(super) fn words_of(p: &mut Panel, t: &Strings) {
    p.name = t.t("panel.name", &[]);
    p.running.title = t.t("panel.spaces", &[]);
    p.foot.open = t.t("keep.tray.open", &[]);
    p.foot.quit = t.t("keep.tray.quit", &[]);
    p.foot.more = t.t(if p.more { "panel.less" } else { "panel.more" }, &[]);
}

/// Changes `p`, the panel shown last, for the time when the engine does not answer.
///
/// It then says that SealedOff is busy. `doing` gives the key of what a Space is busy with; such a
/// Space says so on its row and can't be pressed. A start keeps the engine busy while Touch ID is
/// asked for, so this is what the user sees at that moment.
pub(super) fn waits(p: &mut Panel, doing: &dyn Fn(&str) -> Option<&'static str>, t: &Strings) {
    words_of(p, t);
    p.status = t.t("panel.busy", &[]);
    for r in &mut p.running.rows {
        let Some(key) = doing(&r.id) else { continue };
        r.sub = t.t(
            if key == "busy.opening" {
                "busy.starting"
            } else {
                key
            },
            &[],
        );
        r.say = t.t("panel.say", &[("name", &r.name), ("how", &r.sub)]);
        r.enabled = false;
    }
    // A Space that is starting but has no row yet can't be chosen from the *Start* list either.
    if let Some(start) = &mut p.running.start {
        for b in &mut start.list {
            let id = b.key.trim_start_matches("act:");
            b.enabled &= doing(id).is_none();
        }
    }
}

/// Returns how many Spaces are open, in the words beside SealedOff's name.
pub(super) fn status(open: usize, t: &Strings) -> String {
    match open {
        0 => t.t("panel.status.none", &[]),
        n => t.plural("panel.status", n as u64, &[]),
    }
}

/// Returns the whole panel. `advanced` is whether the Advanced switch is on.
///
/// The short panel has a row only for each Space that is open, starting or stopping. The others are
/// behind one *Start a Space* button. With `s.more` the panel also has a row with Start for every
/// other Space, *Stop all*, SealedOff's own work, the USB section even if nothing is plugged in,
/// and the time of the newest line of the activity.
pub(super) fn panel(l: &Look, s: &State, advanced: bool, t: &Strings) -> Panel {
    let rest = s.more;
    // A Space that is starting or stopping has its row at the top, also in the short panel.
    let top = |x: &Line| x.open || (x.busy && x.instead.is_some());
    let (open, stopped): (Vec<&Line>, Vec<&Line>) = l
        .spaces
        .iter()
        .filter(|x| !x.throwaway)
        .partition(|x| top(x));
    let throwaways = l.spaces.iter().filter(|x| x.throwaway).count();
    // The rows: first the Spaces at the top, then the throwaways as one, then the stopped Spaces.
    let mut rows: Vec<Row> = open
        .iter()
        .map(|x| match x.open {
            true => open_row(x, s, advanced && rest, rest, t),
            false => coming_row(x, s, t),
        })
        .collect();
    if throwaways > 0 {
        rows.push(throwaway_row(l, throwaways, s, rest, t));
    }
    let is_open = open.iter().filter(|x| x.open).count() + throwaways;
    if rest {
        rows.extend(stopped.iter().map(|x| stopped_row(x, s, t)));
    }
    // How much of the Mac all Spaces use together, in words instead of a number.
    let load = l.load.map(|n| match n {
        40.0.. => "panel.load.alot",
        15.0.. => "panel.load.fair",
        _ => "panel.load.little",
    });
    // One button starts any of the Spaces that are not open. Behind *More* each of them has a
    // button of its own instead.
    let start = (!rest && !stopped.is_empty()).then(|| Start {
        title: t.t(
            if rows.is_empty() {
                "panel.start"
            } else {
                "panel.startAnother"
            },
            &[],
        ),
        primary: rows.is_empty(),
        open: s.starting,
        list: stopped
            .iter()
            .map(|x| DeviceButton {
                key: format!("act:{}", x.id),
                title: match &x.instead {
                    Some(how) => t.t("panel.say", &[("name", &x.name), ("how", how)]),
                    None => x.name.clone(),
                },
                enabled: !x.busy,
            })
            .collect(),
        // A failed start is explained here, where the user pressed, because the Space has no row in
        // the short panel.
        note: stopped
            .iter()
            .map(|x| note_of(s, &x.id))
            .find(|n| !n.is_empty())
            .unwrap_or_default(),
    });
    // Connected assistants come before every Space, each with a button that ends its connection.
    rows.splice(0..0, assistant_rows(l, t));
    let mut devices = crate::devices::section(&l.devices, &s.device, advanced, t);
    mark_new(&mut devices.rows, &s.known, t);
    if rest && devices.rows.is_empty() {
        devices.empty = t.t("usb.none", &[]);
    }
    // Everything is put together. An empty text means that the Mac leaves that part out.
    let mut p = Panel {
        status: status(is_open, t),
        more: rest,
        running: Running {
            load: load.map(|k| t.t(k, &[])).unwrap_or_default(),
            stop_all: if !rest || is_open == 0 {
                String::new()
            } else {
                t.t("stopAll", &[])
            },
            empty: if l.spaces.is_empty() {
                t.t("panel.noSpaces", &[])
            } else {
                String::new()
            },
            sound: sound_all(&l.sound, s, t),
            rows,
            work: if rest { l.work.clone() } else { String::new() },
            start,
            ..Default::default()
        },
        today: if rest {
            Today {
                title: t.t("panel.activity", &[]),
                last: t.t("panel.activity.last", &[]),
                at: l.today,
                locale: t.region().locale.clone(),
                hour24: t.region().hour24,
                none: t.t("panel.activity.none", &[]),
            }
        } else {
            Today::default()
        },
        foot: Foot {
            ask: s.asking.then(|| ask(l, t)),
            ..Default::default()
        },
        updates: l.updates.clone(),
        devices,
        microphone: crate::microphone::section(&l.microphone, s.picking, t),
        ..Default::default()
    };
    words_of(&mut p, t);
    p
}

/// Marks as *New* each device that is not in `known`, the devices the user has had a chance to see.
/// With `None`, before the first reading, no device is marked.
pub(super) fn mark_new(rows: &mut [DeviceRow], known: &Option<HashSet<String>>, t: &Strings) {
    for r in rows {
        if known.as_ref().is_some_and(|k| !k.contains(&r.id)) {
            r.badge = t.t("usb.new", &[]);
        }
    }
}

/// Returns the one switch for the sound of all Spaces, or `None` if no Space has sound to switch.
///
/// The switch is on while the sound of any Space is on, and pressing it changes all of them. The
/// line under it says only what the switch can't show, such as which Spaces are off.
pub(super) fn sound_all(a: &AllSound, s: &State, t: &Strings) -> Option<SoundAll> {
    if a.on == 0 && a.off.is_empty() {
        return None;
    }
    let new = a.new.unwrap_or(true);
    // First what is true of the Spaces and of new ones, unless the switch says it all by itself.
    let how = match (a.on, a.off.len()) {
        // All Spaces are on and new ones will be too, or all are off and new ones will be too.
        (_, 0) if new => String::new(),
        (0, _) if !new => String::new(),
        (_, 0) => t.t("sound.how.onNewOff", &[]),
        (0, _) => t.t("sound.how.offNewOn", &[]),
        (_, 1 | 2) => t.t("sound.how.some", &[("names", &and_list(t, &a.off))]),
        (_, n) => t.plural("sound.how.spaces", n as u64, &[]),
    };
    let on = a.on > 0;
    Some(SoundAll {
        heading: t.t("sound.heading", &[]),
        title: t.t("sound.title", &[]),
        on,
        // Lost headphones matter more than that. A Mac Space that changes only at its next start is
        // added to the line.
        how: match (a.held, a.macs.is_empty()) {
            (true, _) => t.t("sound.held", &[]),
            (_, true) => how,
            _ => {
                let said = match how.is_empty() {
                    true => t.t(if on { "sound.how.on" } else { "sound.how.off" }, &[]),
                    false => how,
                };
                let macs = and_list(t, &a.macs);
                let n = a.macs.len() as u64;
                t.plural("sound.how.macs", n, &[("how", &said), ("names", &macs)])
            }
        },
        // The button beside the switch plays on the speakers after headphones were unplugged, or
        // else undoes the last press.
        undo: match (&s.undo, a.held) {
            (_, true) => t.t("sound.here", &[]),
            (Some(_), _) => t.t("sound.undo", &[]),
            _ => String::new(),
        },
        undo_key: if a.held { "sound-here" } else { "sound-undo" }.into(),
    })
}

/// Adds the sound to row `r`, whose Space is open and has a sound card.
///
/// In the short panel the row has a speaker button only while the Space plays. Behind *More*
/// (`rest`) it always has one, and a volume slider while the Space plays.
pub(super) fn with_sound(mut r: Row, now: SoundNow, s: &State, rest: bool, t: &Strings) -> Row {
    // A slider that is being moved shows its own value, which the engine may not have yet.
    let volume = s.volumes.get(&r.id).map_or(now.volume, |v| v.0);
    let on = heard(&SoundNow { volume, ..now });
    let name = [("name", r.name.as_str())];
    let plays = now.playing || s.played.contains_key(&r.id);
    if now.playing {
        let how = match (now.held && now.on, on) {
            _ if now.quieted && now.on => "sound.quieted",
            (true, _) => "sound.waits",
            (_, true) => "sound.playing",
            _ => "sound.unheard",
        };
        r.sub = t.t(how, &[]);
        r.say = t.t("panel.say", &[("name", &r.name), ("how", &r.sub)]);
    }
    if !rest && !plays {
        return r;
    }
    let mut sound = RowSound {
        symbol: speaker(on).into(),
        say: t.t(speaker_does(on), &name),
        ..Default::default()
    };
    // The slider stays when the volume is 0, so that it can be moved up again.
    if rest && plays && now.on {
        sound.volume = Some(volume);
        sound.volume_say = t.t("sound.volume", &name);
    }
    r.sound = Some(sound);
    r
}

/// Returns a row for each connected assistant, and one more while an assistant waits for the user's
/// answer. That one has no button, because the question itself is in a window of its own.
pub(super) fn assistant_rows(l: &Look, t: &Strings) -> Vec<Row> {
    let (light, dark) = shades("graphite");
    let name = t.t("assistants.who", &[]);
    let row = |id: String, sub: String| Row {
        say: t.t("panel.say", &[("name", &name), ("how", &sub)]),
        id,
        name: name.clone(),
        sub,
        light,
        dark,
        symbol: "wand.and.stars".into(),
        on: true,
        top: true,
        ..Default::default()
    };
    let button = t.t("assistants.disconnect", &[]);
    let mut out: Vec<Row> = l
        .assistants
        .iter()
        .map(|(n, how)| Row {
            button_say: t.t("panel.press", &[("what", &button), ("name", &name)]),
            button_key: format!("assistant:{n}"),
            button: button.clone(),
            enabled: true,
            ..row(format!("~assistant-{n}"), how.clone())
        })
        .collect();
    if l.asked {
        out.push(row("~assistant".into(), t.t("assistants.asks", &[])));
    }
    out
}

/// Returns what went wrong with the last press on Space `id`, or an empty text.
pub(super) fn note_of(s: &State, id: &str) -> String {
    s.notes.get(id).map(|(n, _)| n.clone()).unwrap_or_default()
}

/// Returns the row that all kinds of Space rows start from.
///
/// `sub` is the line under the name. The row has one button: `button` is the key of its words
/// (empty for no button), and `key` is the first part of the button's own key, before the Space's
/// id.
pub(super) fn base_row(
    x: &Line,
    s: &State,
    sub: String,
    key: &str,
    button: &str,
    t: &Strings,
) -> Row {
    let (light, dark) = shades(x.color);
    let symbol = Symbol::ALL.into_iter().find(|y| y.key() == x.symbol);
    let button = if button.is_empty() {
        String::new()
    } else {
        t.t(button, &[])
    };
    Row {
        id: x.id.clone(),
        name: x.name.clone(),
        say: if sub.is_empty() {
            x.name.clone()
        } else {
            t.t("panel.say", &[("name", &x.name), ("how", &sub)])
        },
        button_say: t.t("panel.press", &[("what", &button), ("name", &x.name)]),
        button_key: format!("{key}:{}", x.id),
        sub,
        light,
        dark,
        symbol: sf_symbol(symbol.unwrap_or(Symbol::Spark)).into(),
        button,
        enabled: !x.busy,
        note: note_of(s, &x.id),
        ..Default::default()
    }
}

/// Returns the row of an open Space. A press on the row or on *Open* shows the Space in SealedOff's
/// window; there is no Stop button here.
///
/// `expands` means that a press opens the row in place instead, with its windows, its network and
/// its processor use.
pub(super) fn open_row(x: &Line, s: &State, expands: bool, rest: bool, t: &Strings) -> Row {
    // How busy the Space is, in a word, for the line under its name.
    let now = x.own.last().copied().unwrap_or(0.0);
    let busy = t.t(
        match now {
            50.0.. => "running.busy.busy",
            10.0.. => "running.busy.working",
            _ => "running.busy.quiet",
        },
        &[],
    );
    let n = x.windows.len();
    let sub = x.instead.clone().unwrap_or_else(|| match n {
        0 if x.apps == 0 => t.t("running.doing.nothing", &[]),
        0 => t.t("running.doing.noWindows", &[]),
        n => t.plural("running.doing.windows", n as u64, &[("busy", &busy)]),
    });
    // What the row shows while it is opened in place, with the newest windows first.
    let more = (expands && s.open.as_deref() == Some(&x.id)).then(|| RowMore {
        windows: x
            .windows
            .iter()
            .rev()
            .take(WINDOWS)
            .map(|(id, text)| RowWindow {
                id: *id,
                text: text.clone(),
            })
            .collect(),
        net: t.t("panel.net", &[("net", &x.net), ("rate", &rate(t, x.down))]),
        cpu: t.t("panel.cpu", &[("n", &t.number(x.cpu.round() as u64))]),
        graph: x.own.clone(),
        see: t.t("panel.see", &[]),
    });
    let row = Row {
        on: true,
        top: true,
        meter: (now / 20.0).ceil().clamp(1.0, 5.0) as u8,
        expands,
        more,
        ..base_row(x, s, sub, "open", "panel.open", t)
    };
    match x.sound {
        Some(now) if x.instead.is_none() => with_sound(row, now, s, rest, t),
        _ => row,
    }
}

/// Returns the row of a Space that is starting or stopping. It says so, and has no button.
pub(super) fn coming_row(x: &Line, s: &State, t: &Strings) -> Row {
    Row {
        top: true,
        ..base_row(x, s, x.instead.clone().unwrap_or_default(), "open", "", t)
    }
}

/// Returns the row of a Space that is not open, shown only behind *More*. The line under its name
/// is empty, unless the Space is busy or not ready yet.
pub(super) fn stopped_row(x: &Line, s: &State, t: &Strings) -> Row {
    base_row(
        x,
        s,
        x.instead.clone().unwrap_or_default(),
        "act",
        "start",
        t,
    )
}

/// Returns the one row for all `n` throwaways. They are counted and never named, just as in the
/// activity.
pub(super) fn throwaway_row(l: &Look, n: usize, s: &State, rest: bool, t: &Strings) -> Row {
    let x = Line {
        id: THROWAWAYS.into(),
        name: t.t("throwaway.section", &[]),
        color: "graphite",
        symbol: "spark",
        ..Default::default()
    };
    let sub = t.plural("panel.throwaways", n as u64, &[]);
    let row = Row {
        top: true,
        ..base_row(&x, s, sub, "open", "panel.open", t)
    };
    let sounds = l.spaces.iter().filter(|x| x.throwaway);
    // They share one speaker button, which shows sound if the sound of any of them is on.
    let all = sounds.filter_map(|x| x.sound).reduce(|a, b| SoundNow {
        on: a.on || b.on,
        volume: a.volume.max(b.volume),
        playing: a.playing || b.playing,
        held: a.held && b.held,
        quieted: a.quieted && b.quieted,
        ..a
    });
    match all {
        Some(now) => with_sound(row, now, s, rest, t),
        None => row,
    }
}

/// Returns the question that *Quit* asks. It names what matters most: first what the user is still
/// waiting for, then the Spaces set to keep running, and otherwise what happens to the open Spaces.
pub(super) fn ask(l: &Look, t: &Strings) -> Ask {
    let list = and_list(t, &l.kept);
    let kept = |key: &str| t.plural(key, l.kept.len() as u64, &[("names", &list)]);
    // The language decides how one sentence follows another.
    let after = |a: &str, b: &str| t.t("list.sentences", &[("a", a), ("b", b)]);
    if !l.unfinished.is_empty() {
        let mut body = t.t("act.quit.body", &[]);
        if !l.kept.is_empty() {
            body = after(&body, &kept("keep.quit.body"));
        }
        return Ask {
            title: t.plural(
                "act.quit.title",
                l.unfinished.len() as u64,
                &[("name", &and_list(t, &l.unfinished))],
            ),
            body,
            yes: t.t("act.quit.ok", &[]),
            no: t.t("act.quit.stay", &[]),
        };
    }
    if !l.kept.is_empty() {
        return Ask {
            title: kept("keep.quit.title"),
            body: kept("keep.quit.body"),
            yes: t.t("keep.quit.ok", &[]),
            no: t.t("keep.quit.keep", &[]),
        };
    }
    // Some open Spaces lose their files when they stop; those of the others are sealed.
    let (gone, sealed): (Vec<&Line>, Vec<&Line>) = l
        .spaces
        .iter()
        .filter(|x| x.open || x.throwaway)
        .partition(|x| x.forgets || x.throwaway);
    let mut body = match sealed.first() {
        None => String::new(),
        Some(x) if sealed.len() == 1 => t.t("panel.quit.named", &[("name", &x.name)]),
        Some(_) => t.plural("panel.quit", sealed.len() as u64, &[]),
    };
    if !gone.is_empty() {
        let too = t.t("panel.quit.forgets", &[]);
        body = match body.is_empty() {
            true => too,
            false => after(&body, &too),
        };
    }
    Ask {
        title: t.t("panel.quit", &[]),
        body,
        yes: t.t("act.quit.ok", &[]),
        no: t.t("cancel", &[]),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{NOTE_STAYS, UNDO};
    use super::*;
    use sealedoff_engine::sound::SoundBefore;
    use std::time::Instant;

    /// A Space that plays sound at volume 70 and is heard.
    const PLAYS: SoundNow = SoundNow {
        on: true,
        volume: 70,
        playing: true,
        wants: false,
        held: false,
        can: true,
        quieted: false,
    };

    /// Returns a made-up Space named after its id.
    fn space(id: &str, open: bool) -> Line {
        Line {
            id: id.into(),
            name: id.to_uppercase(),
            color: "blue",
            symbol: "briefcase",
            open,
            net: "Online".into(),
            ..Default::default()
        }
    }

    /// Returns a Mac with two Spaces: `home`, which is stopped, and `work`, which is open with two
    /// windows.
    fn look() -> Look {
        Look {
            spaces: vec![
                space("home", false),
                Line {
                    windows: vec![(3, "Editor: Budget".into()), (4, "Editor".into())],
                    apps: 1,
                    own: vec![5.0, 62.0],
                    cpu: 17.0,
                    down: 1_200_000,
                    ..space("work", true)
                },
            ],
            load: Some(17.0),
            ..Default::default()
        }
    }

    /// A connected assistant is above every Space, also in the short panel, and can be disconnected
    /// there. An assistant that waits for an answer has no button in its row.
    #[test]
    fn a_connected_assistant_is_shown_first() {
        let t = Strings::load();
        let l = Look {
            assistants: vec![(7, "Connected since 14:05".into())],
            asked: true,
            ..look()
        };
        let p = panel(&l, &State::default(), false, &t);
        let r = &p.running.rows;
        assert_eq!(r[0].button_key, "assistant:7");
        assert!(r[0].enabled && r[0].sub.contains("14:05"));
        assert_eq!((r[1].button.as_str(), r[2].id.as_str()), ("", "work"));
    }

    /// The short panel holds the open Spaces and one way to start the others. A stopped Space has
    /// no row, and no button stops a Space.
    #[test]
    fn the_short_panel_holds_only_what_is_open() {
        let t = Strings::load();
        let p = panel(&look(), &State::default(), false, &t);
        let r = &p.running.rows;
        assert_eq!(r.len(), 1, "the stopped Space has no row");
        assert_eq!(r[0].id, "work");
        assert_eq!(r[0].sub, "Busy, 2 windows open");
        assert_eq!(
            (r[0].meter, r[0].button.as_str(), r[0].on, r[0].top),
            (4, "Open", true, true)
        );
        assert_eq!(r[0].button_key, "open:work");
        assert_eq!(
            (p.name.as_str(), p.status.as_str()),
            ("SealedOff", "1 Space open")
        );
        let start = p.running.start.clone().unwrap();
        assert_eq!(
            (start.title.as_str(), start.primary, start.open),
            ("Start another Space", false, false)
        );
        assert_eq!(start.list[0].key, "act:home");
        assert_eq!(
            (start.list[0].title.as_str(), start.list[0].enabled),
            ("HOME", true)
        );
        // What is behind *More* is missing, and the word Stop appears nowhere.
        assert_eq!(
            (p.running.stop_all.as_str(), p.running.work.as_str()),
            ("", "")
        );
        assert_eq!((p.today.title.as_str(), p.devices.empty.as_str()), ("", ""));
        assert_eq!((p.more, p.foot.more.as_str()), (false, "More"));
        assert!(!serde_json::to_string(&p).unwrap().contains("Stop"));
        assert!(p.foot.ask.is_none());
    }

    /// With no Space open, the Start button is the main thing in the panel.
    #[test]
    fn with_nothing_open_one_button_starts_a_space() {
        let t = Strings::load();
        let mut l = look();
        l.spaces[1].open = false;
        let mut s = State::default();
        let p = panel(&l, &s, false, &t);
        assert!(p.running.rows.is_empty());
        assert_eq!(p.status, "Nothing running");
        let start = p.running.start.unwrap();
        assert_eq!(
            (start.title.as_str(), start.primary),
            ("Start a Space", true)
        );
        assert_eq!(start.list.len(), 2);
        s.starting = true;
        assert!(panel(&l, &s, false, &t).running.start.unwrap().open);
        // A Space that is not ready yet says so in the list.
        l.spaces[0].instead = Some("Not ready yet".into());
        let start = panel(&l, &s, false, &t).running.start.unwrap();
        assert_eq!(start.list[0].title, "HOME. Not ready yet");
        // With every Space open there is nothing to start. With no Spaces at all, the panel says
        // that.
        l.spaces.iter_mut().for_each(|x| x.open = true);
        assert!(panel(&l, &s, false, &t).running.start.is_none());
        let none = panel(&Look::default(), &s, false, &t);
        assert_eq!(none.running.empty, "You have no Spaces yet.");
        assert!(none.running.start.is_none());
    }

    /// Behind *More* are all Spaces, the open ones first and the others with Start, as well as
    /// *Stop all*, the USB section with nothing plugged in, and the time of the newest activity.
    #[test]
    fn more_shows_the_rest() {
        let t = Strings::load();
        let s = State {
            more: true,
            ..Default::default()
        };
        let mut l = look();
        let p = panel(&l, &s, false, &t);
        let r = &p.running.rows;
        assert_eq!((r[0].id.as_str(), r[0].top), ("work", true));
        assert_eq!((r[1].id.as_str(), r[1].top), ("home", false));
        assert_eq!(
            (
                r[1].sub.as_str(),
                r[1].button.as_str(),
                r[1].button_key.as_str(),
                r[1].on
            ),
            ("", "Start", "act:home", false)
        );
        assert_eq!(r[1].say, "HOME");
        assert!(p.running.start.is_none());
        assert_eq!(p.running.load, "using a fair share of your Mac");
        assert_eq!(p.running.stop_all, "Stop all");
        assert_eq!(p.running.work, "", "no work: no line");
        assert_eq!(
            (p.today.title.as_str(), p.today.at, p.today.none.as_str()),
            ("Activity", None, "Nothing yet today")
        );
        assert_eq!(p.devices.title, "USB");
        assert_eq!(p.devices.empty, "No devices connected");
        assert_eq!((p.more, p.foot.more.as_str()), (true, "Less"));
        l.today = Some(1_800_000_000);
        l.work = "Getting Browser ready".into();
        let p = panel(&l, &s, false, &t);
        assert_eq!(p.today.at, Some(1_800_000_000));
        assert_eq!(p.today.last, "Last at {time}");
        assert_eq!(p.running.work, "Getting Browser ready");
        // With no Space open there is nothing to stop.
        l.spaces[1].open = false;
        assert_eq!(panel(&l, &s, false, &t).running.stop_all, "");
    }

    /// Without Advanced no row opens in place, and the panel holds no number and no window's title.
    /// The same is true of the short panel even with Advanced on.
    #[test]
    fn numbers_and_windows_need_advanced_and_more() {
        let t = Strings::load();
        let s = State {
            open: Some("work".into()),
            more: true,
            ..Default::default()
        };
        let short = State {
            open: Some("work".into()),
            ..Default::default()
        };
        for plain in [
            panel(&look(), &s, false, &t),
            panel(&look(), &short, true, &t),
        ] {
            assert!(plain
                .running
                .rows
                .iter()
                .all(|r| r.more.is_none() && !r.expands));
            let all = serde_json::to_string(&plain).unwrap();
            assert!(!all.contains("Budget") && !all.contains('%') && !all.contains("MB/s"));
        }

        let more = panel(&look(), &s, true, &t).running.rows[0]
            .more
            .clone()
            .unwrap();
        assert_eq!(more.windows[0].id, 4, "the newest first");
        assert_eq!(more.windows[1].text, "Editor: Budget");
        assert!(more.net.contains("1.2 MB/s"));
        assert_eq!(more.cpu, "17% of your Mac");
    }

    #[test]
    fn throwaways_are_counted_and_never_named() {
        let t = Strings::load();
        let mut l = look();
        for id in ["throwaway-7", "throwaway-8"] {
            l.spaces.push(Line {
                throwaway: true,
                windows: vec![(1, "Secret".into())],
                ..space(id, true)
            });
        }
        let s = State {
            more: true,
            ..Default::default()
        };
        for p in [
            panel(&l, &s, true, &t),
            panel(&l, &State::default(), false, &t),
        ] {
            let all = serde_json::to_string(&p).unwrap().to_lowercase();
            assert!(!all.contains("throwaway-") && !all.contains("secret"));
            let row = &p.running.rows[1];
            assert_eq!((row.sub.as_str(), row.button.as_str()), ("2 open", "Open"));
            assert!(row.top && !row.expands);
            assert_eq!(p.status, "3 Spaces open");
        }
    }

    /// In the short panel a Space has its speaker button only while it plays. The volume is behind
    /// *More*.
    #[test]
    fn a_space_that_plays_has_its_speaker_and_its_volume_behind_more() {
        let t = Strings::load();
        let mut l = look();
        let rest = State {
            more: true,
            ..Default::default()
        };
        let row = |l: &Look, s: &State| panel(l, s, false, &t).running.rows[0].clone();
        l.spaces[1].sound = Some(SoundNow {
            playing: false,
            ..PLAYS
        });
        assert!(row(&l, &State::default()).sound.is_none());
        let r = row(&l, &rest);
        assert_eq!(r.button, "Open");
        let q = r.sound.unwrap();
        assert_eq!((q.volume, q.say.as_str()), (None, "Turn off WORK’s sound"));

        l.spaces[1].sound = Some(PLAYS);
        let r = row(&l, &State::default());
        assert_eq!(
            (r.sub.as_str(), r.button.as_str()),
            ("Playing sound", "Open")
        );
        assert_eq!(r.say, "WORK. Playing sound");
        assert_eq!(
            r.sound.unwrap().volume,
            None,
            "no volume in the short panel"
        );
        assert_eq!(row(&l, &rest).sound.unwrap().volume, Some(70));

        // A slider that is being moved shows where it is, not the volume the engine still has.
        let mut s = State {
            more: true,
            ..Default::default()
        };
        s.volumes.insert("work".into(), (0, false));
        let q = row(&l, &s).sound.unwrap();
        assert_eq!((q.volume, q.symbol.as_str()), (Some(0), speaker(false)));

        l.spaces[1].sound = Some(SoundNow { on: false, ..PLAYS });
        let r = row(&l, &rest);
        assert_eq!(r.sub, "Wants to play. Sound is off");
        assert_eq!(r.sound.unwrap().volume, None);
        // A stopped Space has no speaker button, and neither has one without a sound card that
        // SealedOff controls.
        l.spaces[1].sound = None;
        assert!(panel(&l, &rest, false, &t)
            .running
            .rows
            .iter()
            .all(|r| r.sound.is_none()));
    }

    #[test]
    fn throwaways_share_one_speaker_and_are_not_named_by_it() {
        let t = Strings::load();
        let mut l = look();
        for (id, playing) in [("throwaway-7", false), ("throwaway-8", true)] {
            l.spaces.push(Line {
                throwaway: true,
                sound: Some(SoundNow { playing, ..PLAYS }),
                ..space(id, true)
            });
        }
        let s = State {
            more: true,
            ..Default::default()
        };
        let p = panel(&l, &s, false, &t);
        let r = &p.running.rows[1];
        assert_eq!(r.sound.as_ref().unwrap().volume, Some(70));
        assert!(!serde_json::to_string(&p).unwrap().contains("throwaway-"));
    }

    /// The switch is on while the sound of any Space is on. The line under it says only what the
    /// switch can't.
    #[test]
    fn the_switch_and_the_line_under_it_say_what_is_true() {
        let t = Strings::load();
        let said = |on, off: &[&str], new, macs: &[&str]| {
            let names = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
            let a = AllSound {
                on,
                off: names(off),
                new,
                macs: names(macs),
                held: false,
            };
            let s = sound_all(&a, &State::default(), &t).unwrap();
            assert_eq!(
                (s.heading.as_str(), s.title.as_str()),
                ("Sound", "Sound from your Spaces")
            );
            (s.how, s.on)
        };
        assert_eq!(said(3, &[], None, &[]), (String::new(), true));
        assert_eq!(
            said(3, &[], Some(false), &[]),
            ("On. New ones start silent".into(), true)
        );
        assert_eq!(said(0, &["Work"], Some(false), &[]), (String::new(), false));
        assert_eq!(
            said(0, &["Work"], None, &[]),
            ("Off. New ones start with sound".into(), false)
        );
        assert_eq!(
            said(2, &["Money", "Work"], None, &[]),
            ("Off in Money and Work".into(), true)
        );
        assert_eq!(
            said(2, &["A", "B", "C"], None, &[]),
            ("Off in 3 Spaces".into(), true)
        );
        assert_eq!(
            said(0, &["Work"], Some(false), &["Studio"]).0,
            "Off everywhere, and in new ones too. Studio follows when it next starts"
        );
        assert!(sound_all(&AllSound::default(), &State::default(), &t).is_none());
        let gone = AllSound {
            on: 2,
            held: true,
            ..Default::default()
        };
        let s = sound_all(&gone, &State::default(), &t).unwrap();
        assert_eq!(s.how, "Headphones gone. Spaces quiet");
        assert_eq!(
            (s.undo.as_str(), s.undo_key.as_str()),
            ("Play on speakers", "sound-here")
        );
        let undo = State {
            undo: Some((SoundBefore::default(), Instant::now() + UNDO)),
            ..Default::default()
        };
        let a = AllSound {
            on: 2,
            ..Default::default()
        };
        assert_eq!(sound_all(&a, &undo, &t).unwrap().undo, "Undo");
    }

    /// The reason a start failed is shown where the user pressed: under the Start button in the
    /// short panel, and under the Space's row behind *More*.
    #[test]
    fn a_failed_start_says_so_where_it_was_pressed() {
        let t = Strings::load();
        let mut s = State::default();
        s.notes.insert(
            "home".into(),
            ("Cancelled.".into(), Instant::now() + NOTE_STAYS),
        );
        let p = panel(&look(), &s, false, &t);
        assert_eq!(p.running.start.unwrap().note, "Cancelled.");
        assert_eq!(p.running.rows[0].note, "");
        s.more = true;
        let p = panel(&look(), &s, false, &t);
        assert_eq!(p.running.rows[1].note, "Cancelled.");
        assert_eq!(p.running.rows[0].note, "");
    }

    /// A Space that is starting has its row in the short panel. The row says so and has no button.
    #[test]
    fn a_space_on_its_way_is_shown_without_more() {
        let t = Strings::load();
        let mut l = look();
        l.spaces[0].busy = true;
        l.spaces[0].instead = Some("Starting…".into());
        let p = panel(&l, &State::default(), false, &t);
        let r = &p.running.rows[0];
        assert_eq!((r.id.as_str(), r.sub.as_str()), ("home", "Starting…"));
        assert_eq!(
            (r.button.as_str(), r.enabled, r.top, r.on),
            ("", false, true, false)
        );
        assert!(p.running.start.is_none(), "nothing else to start");
        assert_eq!(p.status, "1 Space open", "it is not open yet");
    }

    /// While Touch ID is asked for, the engine is held. The panel still shows which Space is
    /// starting.
    #[test]
    fn a_start_that_waits_says_so_without_the_engine() {
        let t = Strings::load();
        let doing = |id: &str| (id == "home").then_some("busy.starting");
        let mut p = panel(&look(), &State::default(), false, &t);
        waits(&mut p, &doing, &t);
        assert_eq!(p.status, "SealedOff is busy");
        assert!(!p.running.start.as_ref().unwrap().list[0].enabled);
        assert!(p.running.rows[0].enabled);
        let rest = State {
            more: true,
            ..Default::default()
        };
        let mut p = panel(&look(), &rest, false, &t);
        waits(&mut p, &doing, &t);
        let r = &p.running.rows;
        assert_eq!((r[1].sub.as_str(), r[1].enabled), ("Starting…", false));
        assert_eq!(p.foot.more, "Less");
    }

    /// A device is new until the panel has shown it or the user has pressed it.
    #[test]
    fn a_device_is_new_until_it_was_seen() {
        let t = Strings::load();
        let rows = |known: Option<&[&str]>| {
            let mut rows: Vec<DeviceRow> = ["1", "2"]
                .into_iter()
                .map(|id| DeviceRow {
                    id: id.into(),
                    ..Default::default()
                })
                .collect();
            let known = known.map(|k| k.iter().map(|x| x.to_string()).collect());
            mark_new(&mut rows, &known, &t);
            rows.into_iter().map(|r| r.badge).collect::<Vec<_>>()
        };
        assert_eq!(rows(None), ["", ""], "before the first reading nothing is");
        assert_eq!(rows(Some(&["1"])), ["", "New"]);
        assert_eq!(rows(Some(&["1", "2"])), ["", ""]);
    }

    /// Quit names what is unfinished first, then what keeps running, and else what is sealed.
    #[test]
    fn quit_asks_in_the_words_that_fit() {
        let t = Strings::load();
        let s = State {
            asking: true,
            ..Default::default()
        };
        let q = |l: &Look| panel(l, &s, false, &t).foot.ask.unwrap();
        let mut l = look();
        let a = q(&l);
        assert_eq!(a.title, "Quit SealedOff?");
        assert_eq!(a.body, "WORK stops and its files are sealed.");
        // The question does not claim that a Space that forgets has its files sealed.
        l.spaces[1].forgets = true;
        assert!(!q(&l).body.contains("sealed"));
        l.kept = vec!["WORK".into()];
        assert_eq!(q(&l).title, "WORK keeps running. Quit anyway?");
        l.unfinished = vec!["Browser".into()];
        let a = q(&l);
        assert_eq!(a.title, "Browser isn’t ready yet");
        assert!(a.body.contains("Quitting SealedOff stops WORK."));
        assert_eq!(q(&Look::default()).body, "");
    }

    /// In every language, each name and number is in its place and no words are missing.
    #[test]
    fn the_panel_is_whole_in_every_language() {
        let names = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for l in sealedoff_words::LANGUAGES {
            let t = Strings::of(l.tag, None);
            let mut l = look();
            l.kept = names(&["WORK", "Acme"]);
            l.today = Some(1_800_000_000);
            for asking in [false, true] {
                let s = State {
                    open: Some("work".into()),
                    more: true,
                    asking,
                    ..Default::default()
                };
                let mut p = panel(&l, &s, true, &t);
                assert_eq!(p.today.locale, t.region().locale);
                assert!(p.today.last.contains("{time}"), "{}", t.tag());
                p.today.last.clear();
                let r = &p.running.rows[0];
                // The row has two windows. Arabic has a form of its own for two, which needs no
                // digit.
                let two = if t.tag() == "ar" {
                    "نافذتان"
                } else {
                    "2"
                };
                assert!(r.sub.contains(two), "{}: {}", t.tag(), r.sub);
                assert!(r.more.as_ref().unwrap().net.contains(&t.size(1_200_000)));
                if let Some(ask) = &p.foot.ask {
                    assert!(ask.title.contains("WORK") && ask.title.contains("Acme"));
                }
                // No gap in a sentence is left unfilled, and no key is shown because its words are
                // missing.
                let all = [&p.status, &r.sub, &r.say, &p.running.load, &p.foot.open];
                for s in all {
                    assert!(!s.is_empty() && !s.contains(['{', '}']), "{}: {s}", t.tag());
                    assert!(!s.starts_with("panel."), "{}: {s}", t.tag());
                }
            }
        }
        // Numbers follow the region, whatever the language is.
        let german = Strings::of("en-GB", Some(sealedoff_words::Region::usual("de")));
        assert_eq!(rate(&german, 1_200_000), "1,2 MB/s");
    }
}
