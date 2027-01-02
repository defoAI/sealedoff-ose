// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines a Space's record: everything that is stored about a Space.
//!
//! The record holds no secret. It also answers what follows from it, above all which settings the
//! Space has ([`SpaceRecord::settings`]): some follow from its kind, whatever the record says.
//!
//! The records are sealed, so that no other program can change them unnoticed ([`crate::sealed`]).
//! A record whose seal does not hold is put at its safest ([`SpaceRecord::make_safest`]) before
//! anything reads it.
//!
//! Where it fits:
//! - `load.rs` reads and writes all records as `spaces.json`; `create.rs` makes new ones; nearly
//!   every module of the engine and the app reads them.
//! - The settings themselves are in the crate `sealedoff_policy`.

use crate::kinds::Kind;
use crate::look::{Color, Symbol};
use crate::{
    appliances, assistants, macs, microphone, opening, personas, size, snapshots, sound, spacefile,
    throwaways, vpnfile,
};
use sealedoff_policy::{Level, Network, Settings};
use serde::{Deserialize, Serialize};

/// What is stored about one Space. It holds no secrets, and the key file beside it holds only the
/// wrapped key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceRecord {
    /// The name of its files on disk and its number for the engine. It never changes, while `name`
    /// may.
    pub id: String,
    /// The name the user sees, unique among Spaces.
    pub name: String,
    /// What the Space is for, as chosen when it was made.
    pub kind: Kind,
    /// Its own settings: what it reaches on the internet, whether text and files may leave it, its
    /// sound, and how it opens unless `opens` says otherwise. Each is shown one to one on its page.
    /// A record from an earlier version holds a level here, which is read as the settings that
    /// level starts a Space with.
    #[serde(alias = "level", deserialize_with = "settings_or_level")]
    pub protection: Settings,
    /// One of the eight named colours; a hex value from an earlier version is read as
    /// the nearest name.
    #[serde(deserialize_with = "Color::deserialize_any")]
    pub color: Color,
    /// Its symbol. None in a record from an earlier version, where the kind's symbol is filled in.
    #[serde(default)]
    pub symbol: Option<Symbol>,
    /// The Space forgets: its files are erased each time it stops.
    pub disposable: bool,
    /// The names, with their subdomains, that the Space reaches when its internet access is a list.
    /// An empty list reaches nothing (NW-1).
    #[serde(default)]
    pub allowlist: Vec<String>,
    /// The apps turned on in this Space: `.desktop` ids of its template's
    /// apps, in the order they were turned on.
    #[serde(default)]
    pub apps: Vec<String>,
    /// Those of `apps` that the user added after the Space was made, the newest first: they are
    /// shown before the others (AP-14). Opening the Space with no app named still opens the first
    /// of `apps`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// The template the Space is built on; `None` for a Space made before there were templates. A
    /// record from an earlier version calls it `system`; its one system, light, is now a template
    /// of that name.
    #[serde(default, alias = "system")]
    pub template: Option<String>,
    /// The Space was made before its template was ready: the template's apps are turned on when it
    /// is.
    #[serde(default)]
    pub fresh: bool,
    /// How many snapshots the Space keeps; `None` means the default.
    #[serde(default)]
    pub retention: Option<snapshots::Retention>,
    /// "Open links in a new throwaway" (PO-3); off in a new Space of any kind.
    #[serde(default)]
    pub links_to_throwaway: bool,
    /// How it reaches the internet: the normal way, through appliances such as Tor, or not at all.
    /// A record from an earlier version is read as the normal way.
    #[serde(default)]
    pub internet: appliances::Internet,
    /// What the screen shows of its VPN file; the file itself is sealed in `keys/<id>.vpn`.
    #[serde(default)]
    pub vpn: Option<vpnfile::VpnInfo>,
    /// Whether the Space is a throwaway: numbered, made from Incognito, and never written to
    /// `spaces.json`.
    #[serde(skip)]
    pub throwaway: bool,
    /// For a throwaway: the Space it was opened for (from a link or a file), whose protection it
    /// keeps.
    #[serde(skip)]
    pub opened_for: Option<String>,
    /// Names the Space never reaches, with their subdomains ("Block … in …").
    #[serde(default)]
    pub blocked: Vec<String>,
    /// Its exact rules, in the order they are judged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<sealedoff_firewall::Rule>,
    /// Whether what is blocked for every Space is blocked here too.
    #[serde(default = "follows", skip_serializing_if = "is_followed")]
    pub follow: bool,
    /// Whether a small virtual machine in front of it enforces its rules, and not a process on the
    /// Mac. With Tor, a VPN or Pi-hole that is so anyway.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wall: bool,
    /// Its lists are read as they are now: the website named most exactly wins. False in a record from
    /// before, where a block always won.
    #[serde(default)]
    pub exact_wins: bool,
    /// Other rules that hold for it too: for a throwaway those of the Spaces it comes from, and for a
    /// Space whose change could not be saved those it had.
    #[serde(skip)]
    pub limits: Vec<crate::firewall::Limit>,
    /// Names, with their subdomains, that its Pi-hole lets through although a blocklist holds them.
    #[serde(default)]
    pub pihole_allowed: Vec<String>,
    /// Whether each wrap of its stored key names this Space. Once that is so, a wrap that doesn't
    /// is refused. In a record from an earlier version it is false until the Space next opens,
    /// which wraps the key again.
    // The field's name in spaces.json does not mention keys: that file says neither that there is a
    // secret nor where one is.
    #[serde(default, rename = "wraps_named")]
    pub keys_bound: bool,
    /// A mark made from its volume key with the integrity key. Anyone can wrap a key of their own
    /// for the Secure Enclave, but a wrap whose key doesn't fit this mark is refused. The mark
    /// reveals nothing of the key. In a record from an earlier version it is none until the Space
    /// next opens.
    #[serde(default, rename = "wrap_mark", skip_serializing_if = "Option::is_none")]
    pub key_mark: Option<String>,
    /// For a Space that forgets: whether the wrap for the master password is known to hold its
    /// stored key. False in a record that does not say: that wrap may hold the key of one run
    /// instead, and is removed at start.
    #[serde(default, rename = "second_wrap_known")]
    pub fallback_is_stored: bool,
    /// How it opens, when chosen by hand; `None`: as the settings it was made with say. Applying a
    /// preset leaves a choice made by hand.
    #[serde(default)]
    pub opens: Option<sealedoff_policy::Unlock>,
    /// About its own password, when it has one: how long Touch ID still opens it, and the wrong
    /// tries. Neither the password nor a key is ever here.
    #[serde(default)]
    pub own: Option<opening::Own>,
    /// How loud it is, 0 to 100. This is not part of `protection`, because it protects nothing.
    #[serde(default = "sound::full", skip_serializing_if = "sound::is_full")]
    pub volume: u8,
    /// Whether it may ask for the microphone; `None`: what a new Space of its kind starts with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone: Option<microphone::Microphone>,
    /// For a Mac Space: its machine and the size of its disk; `None` for a Linux Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<macs::MacRecord>,
    /// "Keep running": the Space starts with SealedOff, and starts again when its VM ends without
    /// being asked to. Only for a Space that opens with SealedOff and keeps its files.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_running: bool,
    /// Its processors and memory; with nothing set they are *Automatic*.
    #[serde(default, skip_serializing_if = "size::Size::is_automatic")]
    pub size: size::Size,
    /// The language of its apps; `None`: the language of SealedOff itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// The kits turned on in it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kits: Vec<String>,
    /// Its assistant may work without asking. This is kept here, in the sealed record, and handed
    /// to the kit when the Space opens; it is never read from the Space's home.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub without_asking: bool,
    /// For a persona: who it is, and its sites; `None` for any other Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<personas::Persona>,
    /// This is the set-up of a template, which no list of Spaces shows; its `template` is the
    /// draft.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub setup: bool,
    /// Its home began as a copy of its template's data: the Space gets that template's new tools,
    /// and its assistant asks as the template's owner set it up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_data: bool,
    /// The GitHub project (`owner/name`) the Space was started for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The Space file it was added from; `None` for a Space made here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<spacefile::Origin>,
    /// Set when an assistant on the Mac made or named the Space; `None` for any other Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_assistant: Option<assistants::ByAssistant>,
    /// Its start-up script, which runs as root in it at each start if its owner let it; `None` for a
    /// Space without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup: Option<crate::startup::Kept>,
}

impl SpaceRecord {
    /// Returns a new Space's record, with nothing chosen but its name, kind, starting settings and
    /// look.
    pub(crate) fn new(
        id: String,
        name: String,
        kind: Kind,
        level: Level,
        color: Color,
        symbol: Symbol,
    ) -> Self {
        // Everything the user did not choose is at the value of a Space that nobody has changed
        // yet.
        SpaceRecord {
            id,
            name,
            kind,
            protection: level.settings(),
            color,
            symbol: Some(symbol),
            disposable: false,
            allowlist: Vec::new(),
            apps: Vec::new(),
            added: Vec::new(),
            template: None,
            fresh: false,
            retention: None,
            links_to_throwaway: false,
            internet: appliances::Internet::Normal,
            vpn: None,
            throwaway: false,
            opened_for: None,
            blocked: Vec::new(),
            rules: Vec::new(),
            follow: true,
            wall: false,
            exact_wins: true,
            limits: Vec::new(),
            pihole_allowed: Vec::new(),
            keys_bound: true,
            key_mark: None,
            fallback_is_stored: true,
            opens: None,
            own: None,
            volume: sound::FULL,
            microphone: None,
            mac: None,
            keep_running: false,
            size: Default::default(),
            language: None,
            kits: Vec::new(),
            without_asking: false,
            persona: None,
            setup: false,
            from_data: false,
            project: None,
            origin: None,
            by_assistant: None,
            startup: None,
        }
    }

    /// Returns the appliances between the Space and the internet, nearest the Space first: its
    /// firewall and those of its way to the internet. None if a process on the Mac carries its
    /// network.
    pub fn chain(&self) -> Vec<appliances::ApplianceKind> {
        use appliances::{ApplianceKind, Internet};
        let more = self.internet.appliances().iter().copied();
        let online = !matches!(self.internet, Internet::Off | Internet::Airgapped);
        // A Mac Space has no agent that could check a machine in front of it.
        let wall = self.wall && online && !self.is_mac();
        let firewall = (wall || more.len() > 0).then_some(ApplianceKind::Firewall);
        firewall.into_iter().chain(more).collect()
    }

    /// Checks whether this is a persona: a Space of the kind Social.
    pub fn is_persona(&self) -> bool {
        self.kind == Kind::Social
    }

    /// Returns its apps in the order they are shown everywhere: those added last first, then the
    /// rest in their own order.
    pub fn apps_shown(&self) -> Vec<String> {
        let added = self.added.iter().filter(|a| self.apps.contains(a));
        let rest = self.apps.iter().filter(|a| !self.added.contains(a));
        added.chain(rest).cloned().collect()
    }

    /// Turns on `app` and shows it first. Returns false if it was on already.
    pub(crate) fn add_app(&mut self, app: &str) -> bool {
        if self.apps.iter().any(|a| a == app) {
            return false;
        }
        self.apps.push(app.to_string());
        self.added.retain(|a| a != app);
        self.added.insert(0, app.to_string());
        true
    }

    /// Checks whether this is a Mac Space.
    pub fn is_mac(&self) -> bool {
        self.mac.is_some()
    }

    /// Puts the record at its safest settings, because it can't be trusted: Locked down (or No
    /// internet if it was so), no network, no sites, no links to throwaways, no VPN file, and Touch
    /// ID every time it opens. Its name, look, apps and disk are kept.
    pub fn make_safest(&mut self) {
        // The strictest settings, silent and without the microphone.
        let offline = self.protection.network == Network::None;
        self.protection = if offline {
            Level::NoInternet
        } else {
            Level::LockedDown
        }
        .settings();
        self.protection.sound = false;
        self.microphone = Some(microphone::Microphone::Block);
        // An airgapped Space stays airgapped (stricter than no internet).
        if !self.airgapped() {
            self.internet = appliances::Internet::Off;
        }
        // Nothing that was allowed one by one is kept.
        self.allowlist.clear();
        self.rules.retain(|r| !r.action.allows());
        self.follow = true;
        self.pihole_allowed.clear();
        self.links_to_throwaway = false;
        self.keep_running = false;
        // Nothing in it is root on the word of a record that can't be trusted. Its own names stay
        // its own, which lets out less.
        if let Some(s) = self.startup.as_mut() {
            s.allowed = None;
        }
        self.vpn = None;
        // The language is sent to every website the Space visits, so only one that the user surely
        // chose may stay.
        self.language = None;
        // A mark made under another key, or copied from elsewhere, would keep the Space shut for
        // good, for example after records are brought to a new Mac with the recovery key. The Space
        // is marked again when it next opens.
        self.key_mark = None;
        self.fallback_is_stored = false;
        // A password of its own stays, because only that opens the key, but its Touch ID period
        // ends. Any other Space asks each time; this is set as if chosen by hand, so that no preset
        // turns it off unasked.
        if let Some(o) = self.own.as_mut() {
            o.until = None;
            o.boot = None;
        } else {
            self.opens = Some(sealedoff_policy::Unlock::TouchIdEveryOpen);
        }
        // A record that can't be trusted doesn't say how a Mac's NVRAM was left, so the next open
        // does not check the NVRAM, and says so.
        if let Some(m) = self.mac.as_mut() {
            m.open = false;
            m.nvram_sha256 = None;
        }
    }

    /// Returns the record a Space has when its change from `self` to `now` could not be saved:
    /// `self`, but with the stricter of both in everything that protects the Space.
    ///
    /// So what the user closed is closed until SealedOff ends, and nothing is open that is not
    /// saved. This covers its internet access, its websites, what may leave it, its sound, devices
    /// and microphone, how it opens, "Keep running", and whether its assistant may work without
    /// asking. A change to another way to the internet counts only if it turns the internet off;
    /// everything else is as it was.
    pub(crate) fn unless_kept(&self, now: &SpaceRecord) -> SpaceRecord {
        let mut r = self.clone();
        r.protection = self.protection.stricter(&now.protection);
        r.allowlist = throwaways::on_both(&self.allowlist, &now.allowlist);
        r.pihole_allowed.retain(|n| now.pihole_allowed.contains(n));
        let more = now.blocked.iter().filter(|n| !self.blocked.contains(n));
        r.blocked.extend(more.cloned());
        // Its rules are those of before, and those it was to have hold besides.
        r.limits.push(now.as_limit());
        if now.internet == appliances::Internet::Off && !self.airgapped() {
            r.internet = appliances::Internet::Off;
        }
        if now.microphone == Some(microphone::Microphone::Block) {
            r.microphone = now.microphone;
        }
        let opens = |r: &SpaceRecord| r.opens.unwrap_or(r.settings().unlock);
        if self.own.is_none() && now.own.is_none() && opens(now) > opens(self) {
            r.opens = now.opens;
        }
        r.keep_running &= now.keep_running;
        r.without_asking &= now.without_asking;
        // A script runs only if the folder and the yes are the same before and after. Its names,
        // which let out less, are those of both.
        match (r.startup.as_mut(), &now.startup) {
            (Some(was), Some(is)) => {
                if was.sha256 != is.sha256 || !is.may_run() {
                    was.allowed = None;
                }
                let more = is.names.iter().filter(|n| !was.names.contains(n));
                let more: Vec<String> = more.cloned().collect();
                was.names.extend(more);
            }
            (Some(was), None) => was.allowed = None,
            _ => {}
        }
        r
    }

    /// Checks whether the Space is airgapped, so that it never has a network device.
    pub fn airgapped(&self) -> bool {
        self.internet == appliances::Internet::Airgapped
    }

    /// Returns the settings the Space follows, and that its page shows: its own, or the fixed ones
    /// of an airgapped Space. A Space whose way to the internet is off reaches nothing, so its
    /// internet access reads as none here: the page has one answer for "no internet".
    pub fn settings(&self) -> sealedoff_policy::Settings {
        let mut s = if self.airgapped() && self.throwaway {
            // A throwaway opened for an airgapped Space also keeps whatever is stricter in
            // Incognito.
            sealedoff_policy::Settings::airgapped().stricter(&self.protection)
        } else if self.airgapped() {
            sealedoff_policy::Settings::airgapped()
        } else {
            let mut s = self.protection;
            if self.internet == appliances::Internet::Off {
                s.network = Network::None;
            }
            // While its assistant works without asking, the assistant chooses what is on the
            // clipboard, so a paste out of the Space asks first, whatever its settings.
            if self.unwatched_assistant() && s.paste_out == sealedoff_policy::Verdict::Allow {
                s.paste_out = sealedoff_policy::Verdict::Ask;
            }
            s
        };
        // The kind alone makes a Space a persona, whatever else its record says, so a record put at
        // its safest keeps the rule between personas. A throwaway opened for a persona keeps that
        // rule too.
        s.persona = self.is_persona() || (self.throwaway && self.protection.persona);
        // Text copied from one of these asks each time on its way to the Mac.
        s.mac_asks |= s.persona || self.unwatched_assistant();
        // A Mac Space can't be handed a device, because nothing of ours runs inside it. A Space
        // that forgets may be handed a drive, never a security key or a wallet.
        if self.is_mac() {
            s.devices = sealedoff_policy::Devices::NONE;
        }
        if self.disposable || self.throwaway {
            s.devices.keys = false;
        }
        s
    }

    /// Returns the level whose preset the settings are, if they are exactly one (for the dev CLI
    /// and tests).
    pub fn level(&self) -> Option<Level> {
        self.protection.preset()
    }
}

/// What a record says that doesn't mention the rules for every Space.
fn follows() -> bool {
    true
}

fn is_followed(b: &bool) -> bool {
    *b
}

/// Reads a record's settings, or the level that a record from an earlier version has in their
/// place.
fn settings_or_level<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Settings, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        /// What earlier versions stored.
        Level(Level),
        Settings(Settings),
    }
    Ok(match Either::deserialize(d)? {
        // In the earlier versions that wrote a level, the other two levels had no sound card: such
        // a Space stays silent until its sound is turned on.
        Either::Level(l) => Settings {
            sound: matches!(l, Level::Everyday | Level::AskFirst),
            ..l.settings()
        },
        Either::Settings(s) => s,
    })
}
