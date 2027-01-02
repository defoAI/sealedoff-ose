// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Hands a USB device that is plugged into the Mac to one Space (DV-1 to DV-11): a security key, a
//! hardware wallet or a drive.
//!
//! A device can be in one place at a time, and a Space can have one device at a time. This file
//! keeps which Space has which device, decides whether a Space may have one, and notes each
//! hand-over in the activity feed. Nothing that a Space says can start a hand-over: no message of
//! the control protocol names a device (DV-10). Steps that may take long are done by the caller,
//! without the engine's lock.
//!
//! How it works:
//! 1. [`SpaceManager::device_begin`] checks that the Space may have the device, and promises it to
//!    the Space.
//! 2. The caller closes a drive on the Mac, and asks the host for the device until the Mac has
//!    given it; the user may have to choose it in the Mac's own menu.
//! 3. [`SpaceManager::device_take`] lets the Space's VM take the device.
//! 4. The caller tells the Space's agent, and reports the answer with
//!    [`SpaceManager::device_ready`].
//! 5. [`SpaceManager::device_back`] takes the device out of the VM at the end and releases it to
//!    the Mac (DV-7).
//!
//! Where it fits:
//! - Called by `crates/desktop-macos` (`devices.rs`), which does the slow steps, and by the app's
//!   *Devices* panel.
//! - The Mac's side is behind the trait [`DeviceHost`]: which devices are plugged in, the token the
//!   Mac gives for a device, and the listener that keeps the Mac itself off it meanwhile.
//!   `crates/platform-macos/src/devices.rs` implements it.
//! - Which devices are a security key, a wallet or a drive is decided in `crates/policy`.

use crate::sealed::Choices;
use crate::{Endpoint, EngineError, SpaceManager};
use sealedoff_hypervisor::{DeviceHost, Plugged};
use sealedoff_policy::devices::{classify, needs_advanced, Classified, Refusal};
use sealedoff_policy::DeviceKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Why a device left its Space (DV-7), for the feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// The user gave it back.
    GivenBack,
    Unplugged,
    /// Its Space stopped, paused or was deleted, or its VM ended.
    SpaceStopped,
    /// The Mac locked, slept or switched user.
    MacLocked,
    /// The Space did not find it, or the user changed what the Space may have.
    NotFound,
    /// SealedOff is quitting.
    Quit,
    /// It was promised but not handed over: the user chose *Not now*, or the Mac did not release
    /// it. The feed does not mention this.
    NotNow,
}

impl Left {
    /// Returns the key of the line in the feed, or `None` for what the feed does not mention.
    fn feed(self) -> Option<&'static str> {
        Some(match self {
            Left::GivenBack => "feed.device.back",
            Left::Unplugged => "feed.device.unplugged",
            Left::SpaceStopped => "feed.device.backStopped",
            Left::MacLocked => "feed.device.backLocked",
            Left::NotFound => "feed.device.notFound",
            Left::Quit => "feed.device.backQuit",
            Left::NotNow => return None,
        })
    }
}

/// Why a device can't go to a Space now. The app has the words for each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "why")]
pub enum Cannot {
    /// This copy of SealedOff can't take devices (it was built without the entitlement that macOS
    /// requires for it).
    ThisCopy,
    /// It is not plugged in any more.
    NotPluggedIn,
    /// SealedOff never hands this kind of thing to a Space (DV-4).
    Never { kind: Refusal },
    /// The device is not on SealedOff's list, so it can be handed over only with Advanced on.
    NeedsAdvanced,
    /// The Space's settings do not allow this kind of device (DV-2).
    NotAllowed,
    /// The Space is not open.
    NotOpen,
    /// The Space was started before it was allowed devices, so its VM has no USB port until it
    /// starts again.
    NextStart,
    /// The Space has a device already (one at a time).
    HasOne,
    /// Another Space has the device, or it is being handed to another Space.
    Elsewhere { space: String },
}

/// What a device is doing now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "is")]
pub enum Where {
    /// With the Mac.
    Free,
    /// It is promised to a Space, but the Mac has not given it yet: the user still has to choose it
    /// in the Mac's menu.
    Waiting { space: String },
    /// In a Space.
    InSpace {
        space: String,
        /// A drive the Space could not read.
        unreadable: bool,
    },
    /// No Space has it, but the Mac cannot use it either: it was handed to SealedOff before, and
    /// the listener stays on because another device is in use (DV-6).
    HeldIdle,
}

/// One plugged-in device as the panel shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLine {
    /// The USB port it is plugged into, as the Mac numbers it.
    pub at: u64,
    pub verdict: Classified,
    /// What the device says of itself, cut to length. It is shown as plain text, and no decision
    /// depends on it.
    pub maker: String,
    pub name: String,
    pub serial: String,
    pub bytes: Option<u64>,
    pub state: Where,
    /// Each Space, with `None` if the device could go to it now, and otherwise the reason why not.
    pub spaces: Vec<(String, Option<Cannot>)>,
    /// The Space that this device goes to by itself whenever it is plugged in and the Space is open
    /// (DV-9).
    pub always: Option<String>,
}

/// A rule *Always use this device in this Space* (DV-9). It is made when the user ticks the box,
/// and listed in Rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlwaysUse {
    pub vendor: u16,
    pub product: u16,
    /// The device's serial number, so that another device of the same model is not taken for it.
    /// Empty for a device without one; the rule then fits any device of that model.
    pub serial: String,
    pub space: String,
    /// The device's name when the rule was made, shown in Rules.
    pub name: String,
}

impl AlwaysUse {
    /// Returns whether `p` is the device this rule was made for.
    fn is(&self, p: &Plugged) -> bool {
        self.vendor == p.identity.vendor
            && self.product == p.identity.product
            && self.serial == p.serial
    }
}

/// A device that a Space has, or that is promised to it.
struct InUse {
    plugged: Plugged,
    kind: DeviceKind,
    /// Whether the VM has taken it. Before that it is only promised.
    taken: bool,
    /// Whether the Space could not read it, as with a drive in an unknown format.
    unreadable: bool,
}

/// The engine's part of handing devices over: the Mac's side, which Space has which device, and the
/// *Always use* rules.
pub struct Devices {
    host: Arc<dyn DeviceHost>,
    /// For each Space, by id, the one device it has or is promised.
    held: BTreeMap<String, InUse>,
    rules: Vec<AlwaysUse>,
    /// The USB ports whose device was taken back: given back by the user, or because the Mac locked
    /// or the Space could not use it. No *Always use* rule hands such a device over again until it
    /// has been unplugged.
    rested: std::collections::BTreeSet<u64>,
}

impl Default for Devices {
    fn default() -> Self {
        Devices {
            host: Arc::new(sealedoff_hypervisor::NoDevices),
            held: BTreeMap::new(),
            rules: Vec::new(),
            rested: Default::default(),
        }
    }
}

/// The name of the sealed record that holds the *Always use* rules.
const RULES: &str = "devices.json";
/// The feed's line for a record of rules that this version cannot read.
const UNREADABLE: &str = "feed.safety.unreadable.devices";

/// How many characters of a device's name are shown.
const LONGEST_NAME: usize = 60;
/// How many characters of a device's maker and of its number are shown.
const LONGEST_WORD: usize = 40;

/// Returns what a device says of itself in a form that is safe to show: plain text on one line, at
/// most `max` characters (DV-10).
fn words(s: &str, max: usize) -> String {
    // Characters that are invisible or change the direction of text go too: a device could use them
    // to look like another one.
    sealedoff_protocol::without_hidden(s)
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

impl SpaceManager {
    /// Sets the Mac's side of devices. Without this call there are no devices.
    pub fn set_device_host(&mut self, host: Arc<dyn DeviceHost>) {
        self.devices.host = host;
    }

    /// Returns the Mac's side of devices.
    pub fn device_host(&self) -> Arc<dyn DeviceHost> {
        self.devices.host.clone()
    }

    /// Reads the *Always use* rules at start. A record that is not trusted or can't be read counts
    /// as holding none.
    pub(crate) fn load_device_rules(&mut self) {
        let read = self.read_choices(RULES, UNREADABLE);
        let again = matches!(read, Choices::Untrusted | Choices::Unreadable);
        let mut rules: Vec<AlwaysUse> = match read {
            Choices::Read(rules) => rules,
            Choices::Missing | Choices::Unreadable => Vec::new(),
            Choices::Untrusted => {
                self.distrusted.push("devices");
                Vec::new()
            }
        };
        let before = rules.len();
        // A rule for a deleted Space is dropped: a new Space with the same id would inherit it.
        rules.retain(|r| self.spaces.contains_key(&r.space));
        let fewer = rules.len() != before;
        self.devices.rules = rules;
        if fewer || again {
            self.write_back("device rules", Self::save_device_rules);
        }
    }

    /// Writes the *Always use* rules to their sealed record.
    fn save_device_rules(&self) -> Result<(), EngineError> {
        self.root
            .write(RULES, &serde_json::to_vec_pretty(&self.devices.rules)?)?;
        Ok(())
    }

    /// Returns why Space `id` may not be handed the device at `at`, of the given kind, now. `None`
    /// means that it may.
    fn device_may(&self, id: &str, kind: DeviceKind, at: u64) -> Option<Cannot> {
        // A Space that does not exist counts as not open.
        let Some(record) = self.spaces.get(id) else {
            return Some(Cannot::NotOpen);
        };
        // What a device shows of itself to a Space is held back by the Space's own agent. A program
        // that is root in the Space could go past that, so such a Space gets no device at all.
        let root = record.runs_as_root() || self.running.get(id).is_some_and(|r| r.as_root);
        if !record.settings().may_have(kind) || root {
            return Some(Cannot::NotAllowed);
        }
        if let Some((other, _)) = self
            .devices
            .held
            .iter()
            .find(|(space, h)| h.plugged.at == at && space.as_str() != id)
        {
            return Some(Cannot::Elsewhere {
                space: other.clone(),
            });
        }
        match self.devices.held.get(id) {
            Some(h) if h.plugged.at != at => return Some(Cannot::HasOne),
            _ => {}
        }
        // Only the engine's own record is asked, not the VM. The panel calls this for every device
        // and Space each time it is drawn, and the engine must not wait for a VM's process while it
        // holds its lock. A VM that ended by itself is noticed by its own watch, and a paused VM
        // refuses the device when it is handed over.
        match self.running.get(id) {
            None => Some(Cannot::NotOpen),
            Some(r) if !r.socket => Some(Cannot::NextStart),
            Some(_) => None,
        }
    }

    /// Returns every plugged-in device that the panel shows: what it is, which Space has it, and
    /// where it may go. Hubs and the Mac's own parts are left out. A device that is refused is
    /// listed with the reason.
    pub fn devices(&self, advanced: bool) -> Vec<DeviceLine> {
        let host = &self.devices.host;
        let idle = host.held_idle();
        let mut lines = Vec::new();
        for p in host.plugged() {
            let verdict = classify(&p.identity);
            if matches!(
                verdict,
                Classified::Refused {
                    why: Refusal::Hub | Refusal::Unknown
                }
            ) {
                continue;
            }
            // Where the device is now.
            let state = match self.devices.held.iter().find(|(_, h)| h.plugged.at == p.at) {
                Some((space, h)) if h.taken => Where::InSpace {
                    space: space.clone(),
                    unreadable: h.unreadable,
                },
                Some((space, _)) => Where::Waiting {
                    space: space.clone(),
                },
                None if idle.iter().any(|i| i.at == p.at) => Where::HeldIdle,
                None => Where::Free,
            };
            // Where it could go. A device that is refused, or that needs *Advanced*, goes nowhere.
            let spaces = match verdict.kind() {
                Some(kind) if advanced || !needs_advanced(&verdict) => self
                    .spaces
                    .values()
                    .filter(|r| r.settings().devices.allows(kind))
                    .map(|r| (r.id.clone(), self.device_may(&r.id, kind, p.at)))
                    .collect(),
                _ => Vec::new(),
            };
            let always = self
                .devices
                .rules
                .iter()
                .find(|r| r.is(&p))
                .map(|r| r.space.clone());
            lines.push(DeviceLine {
                at: p.at,
                verdict,
                maker: words(&p.maker, LONGEST_WORD),
                name: words(&p.name, LONGEST_NAME),
                serial: words(&p.serial, LONGEST_WORD),
                bytes: p.bytes,
                state,
                spaces,
                always,
            });
        }
        lines
    }

    /// Promises the device at `at` to Space `id`, if the Space may have it (step 1). Returns the
    /// device and its kind, which the caller then asks the Mac for.
    pub fn device_begin(
        &mut self,
        at: u64,
        id: &str,
        advanced: bool,
    ) -> Result<(Plugged, DeviceKind), Cannot> {
        if !self.devices.host.can_take() {
            return Err(Cannot::ThisCopy);
        }
        let plugged = self
            .devices
            .host
            .plugged()
            .into_iter()
            .find(|p| p.at == at)
            .ok_or(Cannot::NotPluggedIn)?;
        // Some kinds of device are never handed over, and some only with Advanced on.
        let verdict = classify(&plugged.identity);
        let kind = match &verdict {
            Classified::Refused { why } => return Err(Cannot::Never { kind: *why }),
            v if needs_advanced(v) && !advanced => return Err(Cannot::NeedsAdvanced),
            v => v.kind().expect("not refused"),
        };
        if let Some(cannot) = self.device_may(id, kind, at) {
            return Err(cannot);
        }
        self.devices.held.entry(id.to_string()).or_insert(InUse {
            plugged: plugged.clone(),
            kind,
            taken: false,
            unreadable: false,
        });
        Ok((plugged, kind))
    }

    /// Lets the VM of Space `id` take the device, which the Mac gave as `token` (step 3). On an
    /// error the device goes back to the Mac.
    pub fn device_take(&mut self, id: &str, token: &[u8]) -> Result<DeviceKind, EngineError> {
        let kind = match self.devices.held.get(id) {
            Some(h) if !h.taken => h.kind,
            _ => return Err(EngineError::Device("not promised a device".into())),
        };
        // Check again, because the Space may have stopped while the Mac was asked, or its settings
        // may no longer allow the device.
        let at = self.devices.held[id].plugged.at;
        if let Some(cannot) = self.device_may(id, kind, at) {
            self.device_back(id, Left::NotFound);
            return Err(EngineError::CannotTake(cannot));
        }
        let took = self
            .running
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))
            .and_then(|r| r.vm.take_device(token).map_err(EngineError::from));
        if let Err(e) = took {
            self.device_back(id, Left::NotFound);
            return Err(e);
        }
        // The VM has the device; note it in the feed.
        self.devices.held.get_mut(id).expect("promised").taken = true;
        let key = match kind {
            DeviceKind::SecurityKey => "feed.device.used.key",
            DeviceKind::HardwareWallet => "feed.device.used.wallet",
            DeviceKind::Drive => "feed.device.used.drive",
        };
        self.note_or_say(key, Endpoint::Mac, Endpoint::Space(id.into()), None, None);
        Ok(kind)
    }

    /// Records what the Space's agent answered (step 4). Returns whether the device stays in the
    /// Space. A device that the Space did not find goes back. A drive it could not read, or a
    /// security key that did not answer, stays, and the app tells the user.
    pub fn device_ready(&mut self, id: &str, found: bool, readable: bool) -> bool {
        if !found {
            self.device_back(id, Left::NotFound);
            return false;
        }
        if let Some(h) = self.devices.held.get_mut(id) {
            h.unreadable = !readable;
        }
        true
    }

    /// Returns whether any Space has or is promised a device.
    pub fn any_device(&self) -> bool {
        !self.devices.held.is_empty()
    }

    /// Returns the device that Space `id` has or is promised, and whether its VM has taken it.
    pub fn device_of(&self, id: &str) -> Option<(Plugged, DeviceKind, bool)> {
        self.devices
            .held
            .get(id)
            .map(|h| (h.plugged.clone(), h.kind, h.taken))
    }

    /// Takes the device out of Space `id` (step 5, DV-7). It leaves the VM first, and then the
    /// Mac's side is told to release it; the Mac gets it back once SealedOff listens for no device
    /// any more. Returns the device, or `None` if the Space had none. This does not fail: if the VM
    /// does not answer, the device is released all the same.
    pub fn device_back(&mut self, id: &str, why: Left) -> Option<Plugged> {
        let held = self.devices.held.remove(id)?;
        if matches!(why, Left::GivenBack | Left::MacLocked | Left::NotFound) {
            self.devices.rested.insert(held.plugged.at);
        }
        if held.taken {
            if let Some(r) = self.running.get_mut(id) {
                if let Err(e) = r.vm.let_go() {
                    sealedoff_devlog::event!(Warn, "space", id, "its device was not let go: {e}");
                }
            }
        }
        self.devices.host.release(&held.plugged);
        if let Some(key) = why.feed().filter(|_| held.taken || why == Left::NotFound) {
            self.note_or_say(key, Endpoint::Space(id.into()), Endpoint::Mac, None, None);
        }
        Some(held.plugged)
    }

    /// Gives every device back, because the Mac locked or SealedOff quits. Returns the Spaces that
    /// had one.
    pub fn devices_back(&mut self, why: Left) -> Vec<String> {
        let ids: Vec<String> = self.devices.held.keys().cloned().collect();
        for id in &ids {
            self.device_back(id, why);
        }
        ids
    }

    /// Returns, for the thread that watches devices, each Space whose VM took a device, with a
    /// handle to ask the VM whether it still has it. That is done without the engine's lock. The
    /// handle is `None` for a VM that [`Self::devices_check`] can ask at once.
    pub fn device_watches(&self) -> Vec<(String, Option<sealedoff_hypervisor::DeviceWatch>)> {
        self.devices
            .held
            .iter()
            .filter(|(_, h)| h.taken)
            .map(|(id, _)| {
                let watch = self.running.get(id).and_then(|r| r.vm.device_watch());
                (id.clone(), watch)
            })
            .collect()
    }

    /// Keeps the *Always use* rules from handing over the device at `at` until it has been
    /// unplugged. The user chose *Not now*, or a hand-over failed and must not be tried again every
    /// second.
    pub fn device_rest(&mut self, at: u64) {
        self.devices.rested.insert(at);
    }

    /// Takes back every device that was unplugged or that its VM has lost since the last look.
    /// `lost` holds the Spaces whose VM reported this to the watching thread. Returns the Spaces
    /// that had such a device.
    pub fn devices_check(&mut self, lost: &[String]) -> Vec<String> {
        let plugged: Vec<u64> = self.devices.host.plugged().iter().map(|p| p.at).collect();
        let gone: Vec<String> = self
            .devices
            .held
            .iter()
            .filter(|(id, h)| {
                !plugged.contains(&h.plugged.at)
                    || (h.taken
                        && (lost.contains(id)
                            || self.running.get(id.as_str()).is_none_or(|r| {
                                r.vm.device_watch().is_none() && !r.vm.holds_device()
                            })))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &gone {
            self.device_back(id, Left::Unplugged);
        }
        gone
    }

    /// Takes back the device of Space `id` if its settings no longer allow it, because the user
    /// turned off this kind of device or blocked files.
    pub(crate) fn device_follows_settings(&mut self, id: &str) {
        let Some(h) = self.devices.held.get(id) else {
            return;
        };
        let allowed = self
            .spaces
            .get(id)
            .is_some_and(|r| r.settings().may_have(h.kind));
        if !allowed {
            self.device_back(id, Left::NotFound);
        }
    }

    /// Turns *Always use this device in this Space* (DV-9) on or off, for the device the Space has
    /// now. It can't be turned on where [`Self::device_asks_every_time`] is true.
    pub fn device_always(&mut self, id: &str, on: bool) -> Result<(), EngineError> {
        self.record(id)?;
        let Some(h) = self.devices.held.get(id) else {
            return Err(EngineError::Device("no device".into()));
        };
        if on && self.device_asks_every_time(id) {
            return Err(EngineError::Device("asked for every time".into()));
        }
        let p = h.plugged.clone();
        let before = self.devices.rules.clone();
        self.devices.rules.retain(|r| !r.is(&p));
        if on {
            self.devices.rules.push(AlwaysUse {
                vendor: p.identity.vendor,
                product: p.identity.product,
                serial: p.serial.clone(),
                space: id.into(),
                name: words(&p.name, LONGEST_NAME),
            });
        }
        let saved = self.save_device_rules();
        // A rule that was being turned off stays off for this run, even though that could not be
        // saved.
        if saved.is_err() && on {
            self.devices.rules = before;
        }
        saved
    }

    /// Returns whether the user is asked every time a device goes to Space `id`, so that *Always
    /// use* is not possible (DV-9). This holds for a persona and for a Space behind Tor or a VPN: a
    /// device has a number of its own, by which a website could recognise it.
    pub fn device_asks_every_time(&self, id: &str) -> bool {
        self.spaces
            .get(id)
            .is_some_and(|r| r.settings().device_always_asks() || r.internet.hides_address())
    }

    /// Returns every *Always use* rule, for the page Rules.
    pub fn device_rules(&self) -> &[AlwaysUse] {
        &self.devices.rules
    }

    /// Ends one *Always use* rule (Rules › Stop). Returns whether there was such a rule.
    pub fn device_rule_stop(&mut self, rule: &AlwaysUse) -> Result<bool, EngineError> {
        let before = self.devices.rules.len();
        self.devices.rules.retain(|r| r != rule);
        let changed = self.devices.rules.len() != before;
        if changed {
            self.save_device_rules()?;
        }
        Ok(changed)
    }

    /// Removes the rules of Space `id`, which was deleted.
    pub(crate) fn device_rules_forget(&mut self, id: &str) {
        let before = self.devices.rules.len();
        self.devices.rules.retain(|r| r.space != id);
        if self.devices.rules.len() != before {
            self.write_back("device rules", Self::save_device_rules);
        }
    }

    /// Returns the devices that the caller must now hand over because of an *Always use* rule
    /// (DV-9), each with the Space it goes to. The Space must be open and have no device. Left out
    /// are devices that a Space has or is promised, devices taken back since they were plugged in,
    /// and Spaces that ask every time, which a Space may have become since the rule was made.
    pub fn devices_wanted(&mut self) -> Vec<(u64, String)> {
        let mut wanted = Vec::new();
        let plugged = self.devices.host.plugged();
        self.devices
            .rested
            .retain(|at| plugged.iter().any(|p| p.at == *at));
        for p in plugged {
            if self.devices.held.values().any(|h| h.plugged.at == p.at)
                || self.devices.rested.contains(&p.at)
            {
                continue;
            }
            let Some(rule) = self.devices.rules.iter().find(|r| r.is(&p)) else {
                continue;
            };
            let Some(kind) = classify(&p.identity).kind() else {
                continue;
            };
            if self.device_may(&rule.space, kind, p.at).is_none()
                && !self.device_asks_every_time(&rule.space)
            {
                wanted.push((p.at, rule.space.clone()));
            }
        }
        wanted
    }
}
