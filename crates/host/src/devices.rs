// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes the Devices section of the menu bar panel, where the user hands a USB device to a Space.
//!
//! A device plugged into the Mac belongs to the Mac until the user gives it to one Space, and comes
//! back when they press *Give back*. This file only decides what the section shows: each device's
//! name, a line about its state, and the buttons that make sense now.
//!
//! How it works:
//! 1. [`read`] collects what the section needs, under the engine's lock.
//! 2. [`section`] makes a row for each device, following what the user has open ([`Open`]): the
//!    button to begin, the list of Spaces, the question, the step macOS itself asks for, and the
//!    way back.
//! 3. A button carries a key such as `dev:ask:1:work`. The panel hands the key of the pressed
//!    button back, and `menubar/mod.rs` acts on it.
//!
//! Where it fits:
//! - `menubar/look.rs` calls [`read`], `menubar/panel.rs` calls [`section`]. The Mac draws the rows
//!   (`crates/platform-macos`).
//! - Which device may go to which Space is decided in `crates/engine/src/devices.rs`, and the
//!   hand-over is done in `crates/desktop-macos/src/devices.rs`.

use crate::engine::App;
use sealedoff_desktop_macos::devices::{Step, Trouble};
use sealedoff_desktop_macos::Strings;
use sealedoff_engine::devices::{Cannot, DeviceLine, Where};
use sealedoff_engine::SpaceManager;
use sealedoff_platform_macos::tomac::{DeviceButton, DeviceRow, Devices};
use sealedoff_policy::devices::{needs_advanced, Classified, Refusal};
use sealedoff_policy::DeviceKind;
use std::collections::HashMap;

/// What the user has open in the section. A device is named by its number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Open {
    /// The list of Spaces the device could go to.
    Pick(u64),
    /// The question whether the device may go to this Space.
    Ask(u64, String),
    /// The user said yes, and the Space is being opened first. The device is then handed over
    /// without another press.
    Opening(u64, String),
}

/// Everything the section is made from.
#[derive(Default)]
pub(crate) struct DevLook {
    /// Every device that is plugged in, with its state.
    pub lines: Vec<DeviceLine>,
    /// Whether this copy of SealedOff is able to take devices from the Mac.
    pub can_take: bool,
    /// For each Space, the device on its way in or out, and how far that is.
    pub steps: HashMap<String, (u64, Step)>,
    /// What went wrong with a device just now.
    pub trouble: HashMap<u64, Trouble>,
    /// Every Space's name, by its id.
    pub names: HashMap<String, String>,
    /// The Spaces that ask about a device every time (a persona, or a Space behind Tor or a VPN),
    /// and so have no *always*.
    pub asks: Vec<String>,
}

/// Reads what the section needs. It is called with the engine's lock held, so it must be quick: it
/// only asks the Mac what is plugged in.
pub(crate) fn read(app: &App, m: &SpaceManager, advanced: bool) -> DevLook {
    let lines = m.devices(advanced);
    DevLook {
        can_take: m.device_host().can_take(),
        steps: app.desktop.device_steps(),
        trouble: lines
            .iter()
            .filter_map(|l| app.desktop.device_trouble(l.at).map(|t| (l.at, t)))
            .collect(),
        names: m.spaces().map(|r| (r.id.clone(), r.name.clone())).collect(),
        asks: m
            .spaces()
            .filter(|r| m.device_asks_every_time(&r.id))
            .map(|r| r.id.clone())
            .collect(),
        lines,
    }
}

/// Returns what a device is called.
///
/// If its maker is on SealedOff's list, that is the maker's name and the kind of device; otherwise
/// the name the device gives itself, as plain text that the engine has cut to length.
pub(crate) fn name(l: &DeviceLine, t: &Strings) -> String {
    let own = if l.name.is_empty() { &l.maker } else { &l.name };
    match &l.verdict {
        Classified::Known { kind, maker } => t.t(
            match kind {
                DeviceKind::SecurityKey => "device.name.key",
                DeviceKind::HardwareWallet => "device.name.wallet",
                DeviceKind::Drive => "device.name.drive",
            },
            &[("maker", maker)],
        ),
        Classified::Unlisted {
            kind: DeviceKind::Drive,
        } => match l.bytes {
            Some(b) => t.t(
                "device.name.driveSized",
                &[("maker", own), ("size", &t.size(b))],
            ),
            None => t.t("device.name.drive", &[("maker", own)]),
        },
        _ => own.clone(),
    }
}

/// Returns a short name for the device inside a sentence: its maker's name, *drive* or *device*.
fn short(l: &DeviceLine, t: &Strings) -> String {
    match &l.verdict {
        Classified::Known { maker, .. } => maker.to_string(),
        v if v.kind() == Some(DeviceKind::Drive) => t.t("device.short.drive", &[]),
        _ => t.t("device.short.device", &[]),
    }
}

/// Returns the key of the sentence that says why this kind of device never goes to a Space.
fn never(why: Refusal) -> &'static str {
    match why {
        Refusal::Network => "device.never.network",
        Refusal::Typing => "device.never.typing",
        Refusal::CameraOrSound => "device.never.cameraOrSound",
        Refusal::Hub => "device.never.hub",
        Refusal::Mixed => "device.never.mixed",
        Refusal::Unknown => "device.never.unknown",
    }
}

/// Returns why a device can't go to Space `space` now, as a sentence.
fn cannot(c: &Cannot, l: &DevLook, space: &str, t: &Strings) -> String {
    let name = |id: &str| l.names.get(id).cloned().unwrap_or_else(|| id.to_string());
    match c {
        Cannot::ThisCopy => t.t("device.thisCopy", &[]),
        Cannot::NotPluggedIn => t.t("device.cannot.unplugged", &[]),
        Cannot::Never { kind } => t.t(never(*kind), &[]),
        Cannot::NeedsAdvanced => t.t("device.cannot.advanced", &[]),
        Cannot::NotAllowed => t.t("device.cannot.notAllowed", &[("space", &name(space))]),
        Cannot::NotOpen => t.t("device.cannot.notOpen", &[("space", &name(space))]),
        Cannot::NextStart => t.t("device.cannot.nextStart", &[("space", &name(space))]),
        Cannot::HasOne => t.t("device.cannot.hasOne", &[("space", &name(space))]),
        Cannot::Elsewhere { space: other } => t.t(
            "device.cannot.elsewhere",
            &[("space", &name(space)), ("other", &name(other))],
        ),
    }
}

/// Returns what went wrong with a device, as a sentence.
fn trouble(x: &Trouble, l: &DevLook, t: &Strings) -> String {
    let name = |id: &str| l.names.get(id).cloned().unwrap_or_else(|| id.to_string());
    match x {
        Trouble::Cannot(c) => cannot(c, l, "", t),
        Trouble::MacStillUsing => t.t("device.trouble.macStillUsing", &[]),
        Trouble::NotFound { space } => t.t("device.trouble.notFound", &[("space", &name(space))]),
        Trouble::DidNotFinish { space } => {
            t.t("device.trouble.didNotFinish", &[("space", &name(space))])
        }
        Trouble::Mac(_) => t.t("device.trouble.mac", &[]),
    }
}

/// Returns a button with this key and title.
fn button(key: String, title: String, enabled: bool) -> DeviceButton {
    DeviceButton {
        key,
        title,
        enabled,
    }
}

/// Returns whether a device gets a row.
///
/// It does if it is in a Space or could go to one. Devices that SealedOff never hands over, or that
/// are not on its list, get one only with Advanced on. A card reader without a card gets none,
/// because there is no drive yet.
fn shown(l: &DeviceLine, advanced: bool) -> bool {
    if l.state != Where::Free {
        return true;
    }
    match &l.verdict {
        Classified::Refused { .. } => advanced,
        v if needs_advanced(v) => advanced,
        v if v.kind() == Some(DeviceKind::Drive) => l.bytes.is_some_and(|b| b > 0),
        _ => true,
    }
}

/// Fills the row `r` while macOS waits for a step only the user can take, in the Mac's own menu
/// (DV-8): it says what to press there, and has a button to give up.
fn waiting(mut r: DeviceRow, l: &DeviceLine, space: &str, name: &str, t: &Strings) -> DeviceRow {
    let device = if l.name.is_empty() { &l.maker } else { &l.name };
    r.sub = t.t("device.step.menu", &[]);
    r.body = vec![
        t.t("device.step.menu.1", &[]),
        t.t("device.step.menu.2", &[("device", device)]),
        t.t("device.step.menu.3", &[("space", name)]),
    ];
    r.buttons = vec![button(
        format!("dev:notnow:{space}"),
        t.t("device.notNow", &[]),
        true,
    )];
    r
}

/// Returns the row of device `l`: its name, a line about its state, and the buttons that make sense
/// now.
fn row(l: &DeviceLine, look: &DevLook, open: &Option<Open>, t: &Strings) -> DeviceRow {
    let at = l.at;
    let space_name = |id: &str| {
        look.names
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    };
    let mut r = DeviceRow {
        id: at.to_string(),
        name: name(l, t),
        note: look
            .trouble
            .get(&at)
            .map(|x| trouble(x, look, t))
            .unwrap_or_default(),
        ..Default::default()
    };
    let step = look
        .steps
        .iter()
        .find(|(_, (a, _))| *a == at)
        .map(|(space, (_, step))| (space.clone(), *step));
    let device = short(l, t);
    // A device that can't go to any Space only says why.
    if let Classified::Refused { why } = &l.verdict {
        r.sub = t.t(never(*why), &[]);
        return r;
    }
    if !look.can_take {
        r.sub = t.t("device.thisCopy", &[]);
        return r;
    }
    // A step that is under way comes first, then where the device is.
    match (&l.state, step) {
        (_, Some((space, Step::ClosingOnMac))) => {
            r.sub = t.t("device.step.closing", &[("space", &space_name(&space))]);
        }
        (_, Some((space, Step::Entering))) => {
            r.sub = t.t("device.step.entering", &[("space", &space_name(&space))]);
        }
        (_, Some((space, Step::Leaving))) => {
            r.sub = t.t("device.step.leaving", &[("space", &space_name(&space))]);
        }
        (Where::Waiting { space }, _) => r = waiting(r, l, space, &space_name(space), t),
        (_, Some((space, Step::MacsMenu))) => r = waiting(r, l, &space, &space_name(&space), t),
        (Where::InSpace { space, unreadable }, _) => {
            r.sub = t.t(
                "device.in",
                &[("space", &space_name(space)), ("device", &device)],
            );
            if *unreadable && r.note.is_empty() {
                // The Space can't read the drive, or the security key doesn't answer.
                let key = if l.verdict.kind() == Some(DeviceKind::Drive) {
                    "device.unreadable"
                } else {
                    "device.notAnswering"
                };
                r.note = t.t(key, &[("space", &space_name(space))]);
            }
            r.buttons = vec![button(
                format!("dev:back:{space}"),
                t.t("device.back", &[]),
                true,
            )];
        }
        (Where::HeldIdle, _) => {
            // While any device is in a Space, macOS keeps this one from the Mac too. The row names
            // that Space.
            let holder = look.lines.iter().find_map(|o| match &o.state {
                Where::InSpace { space, .. } | Where::Waiting { space } => Some(space.clone()),
                _ => None,
            });
            match holder {
                Some(space) => {
                    r.sub = t.t("device.heldIdle", &[("space", &space_name(&space))]);
                    r.buttons = vec![button(
                        format!("dev:back:{space}"),
                        t.t("device.backToo", &[]),
                        true,
                    )];
                }
                None => r.sub = t.t("device.heldIdle.soon", &[]),
            }
        }
        (Where::Free, _) => match open {
            Some(Open::Ask(a, space)) if *a == at => {
                let s = space_name(space);
                let drive = l.verdict.kind() == Some(DeviceKind::Drive);
                r.body = vec![t.t(
                    if drive {
                        "device.ask.drive"
                    } else {
                        "device.ask.key"
                    },
                    &[("space", &s), ("device", &device)],
                )];
                let asks = look.asks.contains(space);
                if asks {
                    r.body.push(t.t("device.ask.number", &[]));
                }
                // If the Space is not open, the same press opens it first.
                let closed = l
                    .spaces
                    .iter()
                    .any(|(id, why)| id == space && *why == Some(Cannot::NotOpen));
                r.buttons = vec![button(
                    format!("dev:yes:{at}:{space}"),
                    t.t(
                        if closed {
                            "device.openAndUse"
                        } else {
                            "device.use"
                        },
                        &[("space", &s)],
                    ),
                    true,
                )];
                if !asks {
                    r.buttons.push(button(
                        format!("dev:always:{at}:{space}"),
                        t.t("device.always", &[]),
                        true,
                    ));
                }
                r.buttons
                    .push(button("dev:close".into(), t.t("device.notNow", &[]), true));
            }
            Some(Open::Opening(a, space)) if *a == at => {
                r.sub = t.t("device.step.opening", &[("space", &space_name(space))]);
            }
            Some(Open::Pick(a)) if *a == at => {
                for (space, why) in &l.spaces {
                    let s = space_name(space);
                    r.buttons.push(match why {
                        None => button(format!("dev:ask:{at}:{space}"), s, true),
                        // The Space is not open: the question is the same, and a yes opens the
                        // Space first.
                        Some(Cannot::NotOpen) => button(
                            format!("dev:ask:{at}:{space}"),
                            t.t("device.notOpenYet", &[("space", &s)]),
                            true,
                        ),
                        Some(c) => button(
                            format!("dev:no:{at}:{space}"),
                            cannot(c, look, space, t),
                            false,
                        ),
                    });
                }
                r.buttons
                    .push(button("dev:close".into(), t.t("device.notNow", &[]), true));
                r.list = true;
            }
            _ if l.spaces.is_empty() => {
                r.sub = t.t("device.noSpace", &[]);
                r.buttons = vec![button(
                    "dev:choose".into(),
                    t.t("device.chooseSpace", &[]),
                    true,
                )];
            }
            _ => {
                if let Some(space) = &l.always {
                    r.sub = t.t("device.alwaysIn", &[("space", &space_name(space))]);
                }
                r.buttons = vec![button(
                    format!("dev:pick:{at}"),
                    t.t("device.useIn", &[]),
                    true,
                )];
            }
        },
    }
    r
}

/// Returns the section. It has no rows, and so is not drawn, if nothing that is plugged in gets
/// one.
pub(crate) fn section(look: &DevLook, open: &Option<Open>, advanced: bool, t: &Strings) -> Devices {
    Devices {
        title: t.t("usb.title", &[]),
        empty: String::new(),
        rows: look
            .lines
            .iter()
            .filter(|l| shown(l, advanced))
            .map(|l| row(l, look, open, t))
            .collect(),
    }
}

/// Hands devices to Spaces without the panel, for development only, to check with a real device
/// what happens after the user's presses.
///
/// `SEALEDOFF_TRY_DEVICE` is a list of `maker:model=space[:seconds]`, separated by commas, with
/// hexadecimal numbers (see docs/development.md). Each Space is opened, the device is handed over
/// and, if seconds are given, given back after them. The user still has to take the step in the
/// Mac's own menu.
#[cfg(debug_assertions)]
pub(crate) fn try_from_env(d: &std::sync::Arc<sealedoff_desktop_macos::Desktop>) {
    use std::time::{Duration, Instant};
    let Ok(plan) = std::env::var("SEALEDOFF_TRY_DEVICE") else {
        return;
    };
    let d = d.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        for item in plan.split(',').filter(|i| !i.is_empty()) {
            let parsed = (|| {
                let (ids, to) = item.split_once('=')?;
                let (vendor, product) = ids.split_once(':')?;
                let (space, secs) = to.split_once(':').unwrap_or((to, ""));
                Some((
                    u16::from_str_radix(vendor, 16).ok()?,
                    u16::from_str_radix(product, 16).ok()?,
                    space.to_string(),
                    secs.parse::<u64>().ok(),
                ))
            })();
            let Some((vendor, product, space, secs)) = parsed else {
                eprintln!("SealedOff: try: not understood: {item}");
                continue;
            };
            if d.space(&space).is_none() {
                eprintln!("SealedOff: try: opening {space}");
                if let Err(e) = d.open(&space) {
                    eprintln!("SealedOff: try: {space} did not open: {e}");
                    continue;
                }
            }
            let host = d.engine.lock().unwrap().device_host();
            let Some(at) = host
                .plugged()
                .into_iter()
                .find(|p| p.identity.vendor == vendor && p.identity.product == product)
                .map(|p| p.at)
            else {
                eprintln!("SealedOff: try: {vendor:04x}:{product:04x} is not plugged in");
                continue;
            };
            eprintln!("SealedOff: try: handing {vendor:04x}:{product:04x} to {space}");
            // The device is handed over, and the user gets five minutes for the Mac's own step.
            d.use_device(at, &space, false, true);
            let taken = |d: &sealedoff_desktop_macos::Desktop| {
                d.engine
                    .lock()
                    .unwrap()
                    .device_of(&space)
                    .is_some_and(|(_, _, taken)| taken)
            };
            let until = Instant::now() + Duration::from_secs(300);
            while !taken(&d) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(300));
                if let Some(t) = d.device_trouble(at) {
                    eprintln!("SealedOff: try: {t:?}");
                    break;
                }
            }
            let Some(secs) = secs else { continue };
            if !taken(&d) {
                continue;
            }
            std::thread::sleep(Duration::from_secs(secs));
            eprintln!("SealedOff: try: giving it back");
            d.give_back(&space);
            let until = Instant::now() + Duration::from_secs(30);
            while d.engine.lock().unwrap().device_of(&space).is_some() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(300));
            }
            eprintln!(
                "SealedOff: try: given back: {}",
                d.engine.lock().unwrap().device_of(&space).is_none()
            );
        }
        eprintln!("SealedOff: try: done");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a device at the number `at`, with the Spaces it could go to.
    fn line(
        at: u64,
        verdict: Classified,
        state: Where,
        spaces: &[(&str, Option<Cannot>)],
    ) -> DeviceLine {
        DeviceLine {
            at,
            verdict,
            maker: "Maker".into(),
            name: "SanDisk 3.2 Gen1".into(),
            serial: "1".into(),
            bytes: Some(250_324_451_328),
            state,
            spaces: spaces
                .iter()
                .map(|(s, c)| (s.to_string(), c.clone()))
                .collect(),
            always: None,
        }
    }
    /// A security key on SealedOff's list.
    const KEY: Classified = Classified::Known {
        kind: DeviceKind::SecurityKey,
        maker: "YubiKey",
    };
    /// A drive that is not on the list.
    const DRIVE: Classified = Classified::Unlisted {
        kind: DeviceKind::Drive,
    };

    /// Returns what the section is made from, for these devices and the Spaces Work and Money.
    fn look(lines: Vec<DeviceLine>) -> DevLook {
        DevLook {
            lines,
            can_take: true,
            names: [("money", "Money"), ("work", "Work")]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    /// Returns the keys of a row's buttons.
    fn keys(r: &DeviceRow) -> Vec<&str> {
        r.buttons.iter().map(|b| b.key.as_str()).collect()
    }

    #[test]
    fn a_device_is_called_what_it_is_in_plain_words() {
        let t = Strings::load();
        assert_eq!(
            name(&line(1, KEY, Where::Free, &[]), &t),
            "YubiKey security key"
        );
        assert_eq!(
            name(&line(1, DRIVE, Where::Free, &[]), &t),
            "SanDisk 3.2 Gen1 drive, 250 GB"
        );
    }

    #[test]
    fn nothing_to_show_is_no_section_and_what_never_crosses_needs_advanced() {
        let t = Strings::load();
        let adapter = line(
            2,
            Classified::Refused {
                why: Refusal::Network,
            },
            Where::Free,
            &[],
        );
        let mut reader = line(3, DRIVE, Where::Free, &[("work", None)]);
        reader.bytes = None;
        let l = look(vec![adapter, reader]);
        assert!(section(&l, &None, false, &t).rows.is_empty());
        let with = section(&l, &None, true, &t);
        assert_eq!(with.rows.len(), 1, "a reader with no card is no drive yet");
        assert!(with.rows[0].buttons.is_empty(), "nothing can be pressed");
        assert_eq!(with.rows[0].sub, t.t("device.never.network", &[]));
    }

    #[test]
    fn from_plugged_in_to_in_a_space_by_its_owners_presses() {
        let t = Strings::load();
        let spaces = [("money", None), ("work", Some(Cannot::NotOpen))];
        let l = look(vec![line(1, KEY, Where::Free, &spaces)]);
        // Plugged in: there is one button, and the Mac keeps the device.
        let r = &section(&l, &None, false, &t).rows[0];
        assert_eq!(keys(r), ["dev:pick:1"]);
        // Choosing a Space: one that is open, one that is opened first, and a way out.
        let r = &section(&l, &Some(Open::Pick(1)), false, &t).rows[0];
        assert_eq!(keys(r), ["dev:ask:1:money", "dev:ask:1:work", "dev:close"]);
        assert_eq!(r.buttons[1].title, "Work (not open yet)");
        // For a Space that is not open, a single yes opens it and hands the device over.
        let r = &section(&l, &Some(Open::Ask(1, "work".into())), false, &t).rows[0];
        assert_eq!(r.buttons[0].title, "Open Work and use it there");
        assert_eq!(
            keys(r),
            ["dev:yes:1:work", "dev:always:1:work", "dev:close"]
        );
        let r = &section(&l, &Some(Open::Opening(1, "work".into())), false, &t).rows[0];
        assert_eq!(r.sub, "Opening Work…");
        assert!(r.buttons.is_empty());
        // The one question, worded for the kind of device.
        let r = &section(&l, &Some(Open::Ask(1, "money".into())), false, &t).rows[0];
        assert_eq!(
            r.body,
            ["Money will be the only thing that can talk to this YubiKey. Your Mac can’t use it meanwhile."]
        );
        assert_eq!(
            keys(r),
            ["dev:yes:1:money", "dev:always:1:money", "dev:close"]
        );
        // The Mac's own step: the row says what to press there, and has a way out.
        let mut l = look(vec![line(
            1,
            KEY,
            Where::Waiting {
                space: "money".into(),
            },
            &[],
        )]);
        l.steps.insert("money".into(), (1, Step::MacsMenu));
        let r = &section(&l, &None, false, &t).rows[0];
        assert_eq!(r.sub, "One more step, in your Mac’s menu bar");
        assert_eq!(r.body.len(), 3);
        assert_eq!(keys(r), ["dev:notnow:money"]);
        // In the Space: the row says where the device is, and has one way back.
        let l = look(vec![line(
            1,
            KEY,
            Where::InSpace {
                space: "money".into(),
                unreadable: false,
            },
            &[],
        )]);
        let r = &section(&l, &None, false, &t).rows[0];
        assert_eq!(r.sub, "Money is using your YubiKey");
        assert_eq!(keys(r), ["dev:back:money"]);
    }

    #[test]
    fn a_drive_is_asked_for_in_its_own_words_and_a_persona_has_no_always() {
        let t = Strings::load();
        let mut l = look(vec![line(1, DRIVE, Where::Free, &[("work", None)])]);
        let r = &section(&l, &Some(Open::Ask(1, "work".into())), false, &t).rows[0];
        assert_eq!(
            r.body,
            ["Work will be able to read and change everything on this drive. Your Mac can’t use it meanwhile."]
        );
        l.asks.push("work".into());
        let r = &section(&l, &Some(Open::Ask(1, "work".into())), false, &t).rows[0];
        assert_eq!(r.body.len(), 2, "its own number is said");
        assert_eq!(keys(r), ["dev:yes:1:work", "dev:close"]);
    }

    #[test]
    fn what_is_in_the_way_is_said_in_its_own_sentence() {
        let t = Strings::load();
        // No Space may have devices yet: the row leads to the Spaces.
        let l = look(vec![line(1, KEY, Where::Free, &[])]);
        let r = &section(&l, &None, false, &t).rows[0];
        assert_eq!(r.sub, "No Space uses devices yet");
        assert_eq!(keys(r), ["dev:choose"]);
        // This copy can't take devices: the row says so, and there is nothing to press.
        let mut l = look(vec![line(1, KEY, Where::Free, &[("money", None)])]);
        l.can_take = false;
        let r = &section(&l, &None, false, &t).rows[0];
        assert!(r.buttons.is_empty());
        assert_eq!(r.sub, "This copy of SealedOff can’t use devices");
        // The Mac can't use one device while another is in a Space, and the row says which Space
        // causes it.
        let l = look(vec![
            line(1, KEY, Where::HeldIdle, &[]),
            line(
                2,
                DRIVE,
                Where::InSpace {
                    space: "work".into(),
                    unreadable: true,
                },
                &[],
            ),
        ]);
        let s = section(&l, &None, false, &t);
        assert_eq!(
            s.rows[0].sub,
            "Your Mac gets it back when Work is finished with its device"
        );
        assert_eq!(keys(&s.rows[0]), ["dev:back:work"]);
        assert_eq!(
            s.rows[1].note,
            t.t("device.unreadable", &[("space", "Work")])
        );
        // A security key that doesn't answer: the row says how to get it working again.
        let l = look(vec![line(
            1,
            KEY,
            Where::InSpace {
                space: "money".into(),
                unreadable: true,
            },
            &[],
        )]);
        let r = &section(&l, &None, false, &t).rows[0];
        assert_eq!(r.note, t.t("device.notAnswering", &[("space", "Money")]));
        assert_eq!(keys(r), ["dev:back:money"]);
        // What just went wrong is shown under the device's row.
        let mut l = look(vec![line(1, DRIVE, Where::Free, &[("work", None)])]);
        l.trouble.insert(1, Trouble::MacStillUsing);
        assert_eq!(
            section(&l, &None, false, &t).rows[0].note,
            "Your Mac is still using this drive. Close what has it open, then try again."
        );
    }
}
