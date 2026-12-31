// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads everything the menu bar panel shows.
//!
//! The engine's lock is held only for as long as the reading takes. If something else holds it,
//! this file waits a moment and then gives up: the panel shows what it showed last and says that
//! SealedOff is busy.
//!
//! How it works:
//! 1. The jobs, the monitor's last sample and the Mac's microphones are read first, without the
//!    engine's lock.
//! 2. Under the lock, everything the engine knows is read together, so that it belongs to one
//!    moment.
//! 3. After that, each Space becomes a [`Line`], and the lines and the rest a [`Look`].
//!
//! Where it fits:
//! - Called by `mod.rs` each time the open panel is read; `panel.rs` makes the panel from the
//!   result.
//! - The overview of the Spaces is the one SealedOff's window uses (`../spaces.rs`).

use super::jobwords::{app_name, own_work, unfinished};
use super::ADVANCED;
use crate::engine::may_name;
use crate::microphone::MicLook;
use crate::spaces;
use crate::spaces::Overview;
use sealedoff_desktop_macos::Strings;
use sealedoff_engine::monitor::{Kind, Watched};
use sealedoff_engine::sound::SoundNow;
use sealedoff_engine::NextStart;
use std::sync::atomic::Ordering;
use std::sync::TryLockError;
use std::time::{Duration, Instant};

/// How long the panel waits for the engine before it says that SealedOff is busy.
pub(super) const PATIENCE: Duration = Duration::from_millis(150);

/// What the panel knows about one Space, for its row.
#[derive(Default)]
pub(super) struct Line {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) color: &'static str,
    pub(super) symbol: &'static str,
    pub(super) open: bool,
    pub(super) throwaway: bool,
    /// Whether its files are erased when it stops.
    pub(super) forgets: bool,
    /// What the row says instead of how busy the Space is: that it is starting, stopping, paused or
    /// not ready yet.
    pub(super) instead: Option<String>,
    /// Whether something is being done with the Space, so that a press on its row would do nothing.
    pub(super) busy: bool,
    /// How many of its apps are open.
    pub(super) apps: usize,
    /// Its open windows, oldest first: each one's number and what it may be called here.
    pub(super) windows: Vec<(u32, String)>,
    /// Its use of its own processors over the last minute, in percent.
    pub(super) own: Vec<f32>,
    /// Its share of the whole Mac's processors now, in percent.
    pub(super) cpu: f32,
    /// What it receives from the internet now, in bytes a second.
    pub(super) down: u64,
    /// How it reaches the internet, in words.
    pub(super) net: String,
    /// What it does with sound. `None` if it has no sound card that SealedOff controls, as a Mac
    /// Space has not.
    pub(super) sound: Option<SoundNow>,
}

/// Everything the panel is made from.
#[derive(Default)]
pub(super) struct Look {
    pub(super) spaces: Vec<Line>,
    /// The share of the Mac's processors that all VMs use together, in percent. `None` while no VM
    /// runs.
    pub(super) load: Option<f32>,
    /// SealedOff's own work, in words. Empty if there is none.
    pub(super) work: String,
    /// When the newest line of the activity was written, in seconds since 1970.
    pub(super) today: Option<u64>,
    /// What about updates waits for the user, in words. Empty if nothing does.
    pub(super) updates: String,
    /// The names of the Spaces that are set to keep running and run now.
    pub(super) kept: Vec<String>,
    /// What the user asked for that is not ready yet, by name.
    pub(super) unfinished: Vec<String>,
    pub(super) sound: AllSound,
    /// The devices plugged into the Mac, and how far a hand-over has got.
    pub(super) devices: crate::devices::DevLook,
    /// Which Space hears the microphone, and which one asks to.
    pub(super) microphone: MicLook,
    /// The assistants connected now: each connection's number, and how it stands in words.
    pub(super) assistants: Vec<(u64, String)>,
    /// Whether an assistant waits for the user's answer, to a request or to connect.
    pub(super) asked: bool,
}

/// The sound of all Spaces together, for the one switch. A throwaway is not counted, because it is
/// never named.
#[derive(Default)]
pub(super) struct AllSound {
    /// How many Spaces have their sound on.
    pub(super) on: usize,
    /// The names of the Spaces that have it off.
    pub(super) off: Vec<String>,
    /// Whether new Spaces start with sound, as *All on* or *All off* last set it. `None` if neither
    /// was ever pressed.
    pub(super) new: Option<bool>,
    /// The names of the Spaces that take on the change only when they next start.
    pub(super) macs: Vec<String>,
    /// Whether Spaces are silent because headphones were unplugged.
    pub(super) held: bool,
}

impl super::Inner {
    /// Returns what there is to show now, or `None` if the engine does not answer in time.
    pub(super) fn look(&self) -> Option<Look> {
        let app = self.app();
        let d = &app.desktop;
        let hide = app.settings_now().hide_details;
        // What needs no engine is read before its lock is taken.
        let work = app.jobs.snapshot();
        let vms = app.monitor.snapshot();
        let there = crate::microphone::there();
        let since = Instant::now();
        let (mut o, named, kept, devices, sounds, all, microphone) = {
            // The lock is tried again every few milliseconds until the time is up.
            let m = loop {
                match d.engine.try_lock() {
                    Ok(m) => break m,
                    Err(TryLockError::Poisoned(_)) => return None,
                    Err(_) if since.elapsed() > PATIENCE => return None,
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            };
            // Everything from here to the end of this block is read under the lock.
            let o = spaces::overview_now(app, &m);
            let named: Vec<bool> = o.spaces.iter().map(|s| may_name(&m, &s.id, hide)).collect();
            let kept = m.kept_ids().into_iter().filter(|id| m.is_running(id));
            let kept = kept.filter_map(|id| m.space(&id).map(|r| r.name.clone()));
            let devices = crate::devices::read(app, &m, ADVANCED.load(Ordering::SeqCst));
            let of = |s: &spaces::Space| m.sound_now(&s.id).filter(|x| x.can && s.mac.is_none());
            let sounds: Vec<_> = o.spaces.iter().map(of).collect();
            let mut all = AllSound {
                new: m.new_spaces_sound(),
                ..Default::default()
            };
            all.held = sounds.iter().flatten().any(|x| x.held && x.on);
            for s in o.spaces.iter().filter(|s| !s.throwaway) {
                match m.sound_now(&s.id) {
                    Some(x) if x.can && x.on => all.on += 1,
                    Some(x) if x.can => all.off.push(s.name.clone()),
                    _ => {}
                }
                if s.next_start.contains(&NextStart::Sound) {
                    all.macs.push(s.name.clone());
                }
            }
            let microphone = MicLook::read(&m, there);
            (o, named, kept.collect(), devices, sounds, all, microphone)
        };
        // The lock is free again. The rest is put into words.
        o.activity = crate::jobs::activity(&work);
        let cores = sealedoff_hypervisor::usage::cores().max(1) as f32;
        let t = &self.words;
        let (assistants, asked) = crate::control::there(t);
        // Each Space's line joins what the engine, the window host and the monitor know about it.
        let spaces = o
            .spaces
            .iter()
            .zip(named)
            .zip(sounds)
            .map(|((s, named), sound)| {
                let view = d.space(&s.id);
                let windows = view.as_ref().map(|v| v.open_windows()).unwrap_or_default();
                let vm = vms
                    .iter()
                    .find(|v| v.kind == Kind::Space && v.subject == s.id);
                let last = vm.and_then(|v| v.history.last());
                Line {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    color: s.color,
                    symbol: s.symbol,
                    open: s.open,
                    throwaway: s.throwaway,
                    forgets: s.disposable,
                    instead: instead(&o, s, t),
                    busy: s.busy.is_some(),
                    apps: view.map_or(0, |v| v.launched().len()),
                    windows: spaces::now_windows(windows, named)
                        .into_iter()
                        .map(|w| {
                            let app = app_name(&o, t, &w.app);
                            let text = match (app.is_empty(), w.title.is_empty()) {
                                (false, false) => t.t("list.pair", &[("a", &app), ("b", &w.title)]),
                                (true, _) => w.title,
                                _ => app,
                            };
                            (w.id, text)
                        })
                        .collect(),
                    own: vm.map(|v| own(v, cores)).unwrap_or_default(),
                    cpu: last.map_or(0.0, |l| l.cpu),
                    down: last.map_or(0, |l| l.down),
                    net: net(s, t),
                    sound,
                }
            })
            .collect();
        Some(Look {
            spaces,
            load: (!vms.is_empty()).then(|| {
                vms.iter()
                    .filter_map(|v| v.history.last())
                    .map(|l| l.cpu)
                    .sum()
            }),
            work: own_work(&o, t),
            today: o.events.first().map(|e| e.at),
            updates: crate::updates::told(d, t).unwrap_or_default(),
            kept,
            unfinished: unfinished(&o, t),
            sound: all,
            devices,
            microphone,
            assistants,
            asked,
        })
    }
}

/// Returns what a Space's row says instead of how busy it is, or `None` if there is nothing special
/// to say.
pub(super) fn instead(o: &Overview, s: &spaces::Space, t: &Strings) -> Option<String> {
    let key = match &s.busy {
        // If the Space is open already, only an app is being opened in it, which says nothing about
        // the Space itself.
        Some(b) if b.key == "busy.opening" && s.open => return None,
        Some(b) if b.key == "busy.opening" => "busy.starting",
        Some(b) => b.key,
        None if s.paused => "throwaway.paused",
        None if !s.open && spaces::not_ready(o, s) => "panel.notReady",
        None => return None,
    };
    Some(t.t(key, &[]))
}

/// Returns how much of its own processors a VM used over the last minute, from 0 to 100. This says
/// how busy the VM is, whatever its size.
pub(super) fn own(v: &Watched, cores: f32) -> Vec<f32> {
    let part = cores / v.cpus.max(1) as f32;
    v.history
        .iter()
        .map(|h| (h.cpu * part).min(100.0))
        .collect()
}

/// Returns how a Space reaches the internet, in a few words.
pub(super) fn net(s: &spaces::Space, t: &Strings) -> String {
    let walled = !s.firewalls.is_empty();
    t.t(
        net_key(s.protection.access, s.internet, &s.chain, walled),
        &[],
    )
}

/// Returns the words for a Space's internet, by its access, its way out, its appliances and whether
/// it goes through a firewall. One that does is never said to reach any website.
fn net_key(access: &str, internet: &str, chain: &[&str], walled: bool) -> &'static str {
    if access == "none" {
        "running.net.offline"
    } else if internet == "through" && chain.contains(&"tor") {
        "running.net.tor"
    } else if internet == "through" {
        "running.net.vpn"
    } else if access == "list" {
        "running.net.strict"
    } else if walled {
        "running.net.firewall"
    } else {
        "running.net.open"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_space_behind_a_firewall_is_not_said_to_reach_any_website() {
        assert_eq!(net_key("any", "normal", &[], false), "running.net.open");
        assert_eq!(net_key("any", "normal", &[], true), "running.net.firewall");
        assert_eq!(net_key("list", "normal", &[], true), "running.net.strict");
        assert_eq!(net_key("any", "through", &["tor"], true), "running.net.tor");
        assert_eq!(net_key("none", "normal", &[], true), "running.net.offline");
    }
}
