// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The rules for what a Space may do, and for what may cross between Spaces (requirements PO-1,
//! PO-2, SP-4, SE-3).
//!
//! A Space has its own [`Settings`]: what it reaches on the internet, whether text and files may
//! leave it, whether it has sound, and how it opens. A [`Level`] is only a preset: the settings a
//! new Space starts with (see "What a new Space starts with" in docs/product-requirements.md).
//! After that, only the Space's own settings count.
//!
//! A *crossing* is a paste or a file that goes from one Space to another, or between a Space and
//! the Mac. [`crossing`] decides whether it is allowed, asked about or blocked, and gives the key
//! of the sentence that the activity feed shows (PO-7).
//!
//! This crate does no I/O, so that tests can cover every rule.
//!
//! The files beside this one:
//! - `devices.rs`: which devices plugged into the Mac may be handed to a Space.
//!
//! Where it fits:
//! - The engine asks it before every crossing (`crossings.rs`, `files.rs`, `to_mac.rs`) and keeps
//!   the settings and the [`Rules`] in its sealed records.
//! - The hypervisor crate checks a VM's devices against the settings, and `crates/desktop-macos`
//!   asks it where a link opens.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

pub mod devices;
pub use devices::{DeviceKind, Devices};

/// The decision about a crossing, from the strictest to the least strict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Verdict {
    Block,
    Ask,
    Allow,
}

/// The protection levels. Each `alias` is the name that the level had in earlier versions, which
/// old records and Audit lines still contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Level {
    /// Works like a normal Mac, but is kept apart from everything else.
    #[serde(alias = "Relaxed")]
    Everyday,
    /// Asks before anything leaves the Space.
    #[serde(alias = "Standard")]
    AskFirst,
    /// Reaches only the websites the user picks, and needs Touch ID to open.
    #[serde(alias = "Strict")]
    LockedDown,
    /// Is never online.
    #[serde(alias = "Offline")]
    NoInternet,
}

/// What a Space reaches on the internet, from the strictest to the least strict, as in [`Verdict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Network {
    None,
    Allowlist,
    Direct,
}

/// How a Space opens, from the least strict to the strictest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Unlock {
    /// Open whenever SealedOff itself is unlocked.
    WithSealedOff,
    /// Touch ID each time it opens (SE-3).
    TouchIdEveryOpen,
    /// A password of its own; for a period after it was typed, Touch ID is enough (SE-7, SE-8). No
    /// level starts with this: the user has to choose it.
    OwnPassword,
}

impl Unlock {
    /// Returns whether a Space that opens this way closes when the Mac locks, sleeps or switches
    /// user (SE-4).
    ///
    /// A Space that asks before it opens closes then. One that opens with SealedOff stays open,
    /// protected by the Mac's own lock.
    pub fn closes_with_mac(self) -> bool {
        !matches!(self, Unlock::WithSealedOff)
    }

    /// Returns whether a Space that opens this way may be set to keep running. Only one that opens
    /// with SealedOff may, since the others close when the Mac locks.
    pub fn may_keep_running(self) -> bool {
        !self.closes_with_mac()
    }
}

/// The settings of one Space, kept in its record and all shown on its page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// What the Space reaches on the internet: everything, only its own list, or nothing.
    pub network: Network,
    /// Whether text may be pasted into it.
    pub paste_in: Verdict,
    /// Whether text may be copied out of it.
    pub paste_out: Verdict,
    /// Whether files may cross into it and out of it.
    pub files: Verdict,
    /// How it opens.
    pub unlock: Unlock,
    /// Whether the sound of its apps is heard. It has a sound card either way, unless `no_card` is
    /// set.
    pub sound: bool,
    /// Whether it has no sound card at all, so that nothing can ever turn its sound on. True for an
    /// airgapped Space.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_card: bool,
    /// How many seconds after a copy *from* this Space SealedOff's clipboard forgets it (for a
    /// password copied out of an airgapped Space). `None` keeps it until the next copy.
    pub clipboard_clears_after: Option<u32>,
    /// Whether it is a persona, a Space of the kind Social. A paste between two personas asks every
    /// time, whatever their levels.
    #[serde(default)]
    pub persona: bool,
    /// Whether a copy from it to the Mac asks every time, even if the user said "always allow"
    /// before. True for an airgapped Space, a persona, and a Space whose assistant works without
    /// asking.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mac_asks: bool,
    /// Which kinds of device plugged into the Mac the user may hand to it; none for a new Space.
    /// The VM only has a USB controller if this allows a kind (VM-2).
    #[serde(default, skip_serializing_if = "Devices::is_none")]
    pub devices: Devices,
}

/// How many seconds a copy out of an airgapped Space is kept.
pub const AIRGAPPED_CLIPBOARD_SECS: u32 = 30;

impl Settings {
    /// Returns the settings an airgapped Space starts with, whatever its level.
    ///
    /// It is never online. What comes in asks first; text may be copied out to another Space
    /// without a question, and is forgotten after 30 s.
    pub fn airgapped() -> Settings {
        Settings {
            network: Network::None,
            paste_in: Verdict::Ask,
            paste_out: Verdict::Allow,
            files: Verdict::Ask,
            unlock: Unlock::TouchIdEveryOpen,
            sound: false,
            no_card: true,
            clipboard_clears_after: Some(AIRGAPPED_CLIPBOARD_SECS),
            persona: false,
            mac_asks: true,
            devices: Devices::NONE,
        }
    }

    /// Returns the stricter of the two for each setting. Every field is named here, so that the
    /// compiler reports a new one that was forgotten.
    pub fn stricter(&self, other: &Settings) -> Settings {
        let Settings {
            network,
            paste_in,
            paste_out,
            files,
            unlock,
            sound,
            no_card,
            clipboard_clears_after,
            persona,
            mac_asks,
            devices,
        } = *other;
        Settings {
            network: self.network.min(network),
            paste_in: self.paste_in.min(paste_in),
            paste_out: self.paste_out.min(paste_out),
            files: self.files.min(files),
            unlock: self.unlock.max(unlock),
            sound: self.sound && sound,
            no_card: self.no_card || no_card,
            clipboard_clears_after: match (self.clipboard_clears_after, clipboard_clears_after) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
            persona: self.persona || persona,
            mac_asks: self.mac_asks || mac_asks,
            devices: self.devices.stricter(devices),
        }
    }

    /// Returns whether the user may hand the Space a device of this kind (DV-2, DV-5). The kind
    /// must be switched on, and for a drive, files must be allowed to cross at all.
    pub fn may_have(&self, kind: DeviceKind) -> bool {
        self.devices.allows(kind) && (!kind.is_drive() || self.files != Verdict::Block)
    }

    /// Returns whether the question about a device comes every time, without *Always use* (DV-9).
    /// This is so for a persona, because a device used in two personas could show that they are one
    /// person.
    pub fn device_always_asks(&self) -> bool {
        self.persona
    }

    /// Returns how guarded the Space is, to compare two Spaces: the user is told when a file goes
    /// to a less guarded one.
    ///
    /// 3 is never online, 2 reaches only its list, 1 asks or refuses when text leaves, and 0 is the
    /// rest.
    pub fn guard(&self) -> u8 {
        match (self.network, self.paste_out) {
            (Network::None, _) => 3,
            (Network::Allowlist, _) => 2,
            (Network::Direct, Verdict::Allow) => 0,
            (Network::Direct, _) => 1,
        }
    }

    /// Returns a short text for the developer's CLI: the level these settings are the preset of, or
    /// else the main settings.
    pub fn brief(&self) -> String {
        match self.preset() {
            Some(l) => format!("{l:?}"),
            None => format!(
                "{:?}/copy {:?}/files {:?}/sound {}",
                self.network, self.paste_out, self.files, self.sound
            ),
        }
    }

    /// Returns the level whose preset these settings are, if any, for the developer's CLI and
    /// tests. What does not come from a level (being a persona, always asking for the Mac, allowed
    /// devices) is ignored.
    pub fn preset(&self) -> Option<Level> {
        let own = Settings {
            persona: false,
            mac_asks: false,
            devices: Devices::NONE,
            ..*self
        };
        Level::ALL.into_iter().find(|l| l.settings() == own)
    }
}

impl Level {
    /// Every level, from the least strict to the strictest.
    pub const ALL: [Level; 4] = [
        Level::Everyday,
        Level::AskFirst,
        Level::LockedDown,
        Level::NoInternet,
    ];

    /// Returns the settings a new Space of this level starts with (the table in
    /// docs/product-requirements.md).
    pub fn settings(self) -> Settings {
        use Verdict::*;
        match self {
            Level::Everyday => Settings {
                network: Network::Direct,
                paste_in: Allow,
                paste_out: Allow,
                files: Allow,
                unlock: Unlock::WithSealedOff,
                sound: true,
                no_card: false,
                clipboard_clears_after: None,
                persona: false,
                mac_asks: false,
                devices: Devices::NONE,
            },
            Level::AskFirst => Settings {
                network: Network::Direct,
                paste_in: Allow,
                paste_out: Ask,
                files: Ask,
                unlock: Unlock::WithSealedOff,
                sound: true,
                no_card: false,
                clipboard_clears_after: None,
                persona: false,
                mac_asks: false,
                devices: Devices::NONE,
            },
            Level::LockedDown => Settings {
                network: Network::Allowlist,
                paste_in: Allow,
                paste_out: Block,
                files: Ask,
                unlock: Unlock::TouchIdEveryOpen,
                sound: true,
                no_card: false,
                clipboard_clears_after: None,
                persona: false,
                mac_asks: false,
                devices: Devices::NONE,
            },
            Level::NoInternet => Settings {
                network: Network::None,
                paste_in: Allow,
                paste_out: Block,
                files: Ask,
                unlock: Unlock::TouchIdEveryOpen,
                sound: true,
                no_card: false,
                clipboard_clears_after: None,
                persona: false,
                mac_asks: false,
                devices: Devices::NONE,
            },
        }
    }
}

/// One side of a crossing.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Endpoint {
    /// The Mac itself, outside every Space.
    Mac,
    Space(String),
}

/// What crosses: copied text or a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Paste,
    File,
}

/// A decision about a crossing, and the key of the sentence that the activity feed shows for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub verdict: Verdict,
    /// The key of the sentence.
    pub feed: &'static str,
}

/// The "always allow" choices the user made in the activity feed, each for one kind and direction.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Rules {
    always_allow: Vec<(Kind, Endpoint, Endpoint)>,
}

impl Rules {
    /// Records that the user chose "always allow" for this kind and direction.
    pub fn always_allow(&mut self, kind: Kind, from: Endpoint, to: Endpoint) {
        if !self
            .always_allow
            .contains(&(kind, from.clone(), to.clone()))
        {
            self.always_allow.push((kind, from, to));
        }
    }

    /// Returns every "always allow", in the order in which they were given (for the page *Advanced
    /// › Rules*).
    pub fn list(&self) -> &[(Kind, Endpoint, Endpoint)] {
        &self.always_allow
    }

    /// Takes one back, so that this kind and direction asks again. Returns whether there was one.
    pub fn remove(&mut self, kind: Kind, from: &Endpoint, to: &Endpoint) -> bool {
        let before = self.always_allow.len();
        self.always_allow
            .retain(|(k, f, t)| !(*k == kind && f == from && t == to));
        self.always_allow.len() != before
    }

    /// Takes back every one that names a Space, after the Space was deleted. Returns whether there
    /// was one.
    pub fn forget(&mut self, space: &Endpoint) -> bool {
        let before = self.always_allow.len();
        self.always_allow
            .retain(|(_, f, t)| f != space && t != space);
        self.always_allow.len() != before
    }

    /// Returns whether the user chose "always allow" for this kind and direction.
    pub fn contains(&self, kind: Kind, from: &Endpoint, to: &Endpoint) -> bool {
        self.always_allow
            .iter()
            .any(|(k, f, t)| *k == kind && f == from && t == to)
    }
}

/// Returns whether both sides are personas, so that what crosses between them could link them.
pub fn between_personas(from: Option<&Settings>, to: Option<&Settings>) -> bool {
    from.is_some_and(|s| s.persona) && to.is_some_and(|s| s.persona)
}

/// Decides about a paste or a file from `from` to `to`, each with its Space's settings (`None` for
/// the Mac).
///
/// The stricter side wins: a paste needs the source to let it out and the target to let it in. An
/// "always allow" from the user lifts an *ask* but never a *block*, because a block is what the
/// settings promise.
pub fn crossing(
    kind: Kind,
    from: (&Endpoint, Option<&Settings>),
    to: (&Endpoint, Option<&Settings>),
    rules: &Rules,
) -> Decision {
    if from.0 == to.0 {
        return Decision {
            verdict: Verdict::Allow,
            feed: "feed.sameSpace",
        };
    }
    if let (Kind::Paste, Endpoint::Mac) = (kind, to.0) {
        return to_the_mac(from, rules);
    }
    // What each side says: the source about letting it out, the target about letting it in.
    let (out, inn) = match kind {
        Kind::Paste => (from.1.map(|s| s.paste_out), to.1.map(|s| s.paste_in)),
        Kind::File => (from.1.map(|s| s.files), to.1.map(|s| s.files)),
    };
    // Only the Mac has no settings. A Space without settings (it was deleted meanwhile, or never
    // known) is blocked, so that it is never treated as if it were the Mac.
    let side = |e: &Endpoint, v: Option<Verdict>| match (e, v) {
        (_, Some(v)) => v,
        (Endpoint::Mac, None) => Verdict::Allow,
        (Endpoint::Space(_), None) => Verdict::Block,
    };
    let verdict = side(from.0, out).min(side(to.0, inn));
    // Between two personas a paste asks every time. The same words posted by two personas can show
    // that they are one person, so no level and no "always allow" lifts this.
    if kind == Kind::Paste && between_personas(from.1, to.1) {
        return Decision {
            verdict: verdict.min(Verdict::Ask),
            feed: if verdict == Verdict::Block {
                "feed.paste.blocked"
            } else {
                "feed.paste.asked"
            },
        };
    }
    let verdict = if verdict == Verdict::Ask && rules.contains(kind, from.0, to.0) {
        Verdict::Allow
    } else {
        verdict
    };
    let feed = match (kind, verdict) {
        (Kind::Paste, Verdict::Allow) => "feed.paste.allowed",
        (Kind::Paste, Verdict::Ask) => "feed.paste.asked",
        (Kind::Paste, Verdict::Block) => "feed.paste.blocked",
        (Kind::File, Verdict::Allow) => "feed.file.allowed",
        (Kind::File, Verdict::Ask) => "feed.file.asked",
        (Kind::File, Verdict::Block) => "feed.file.blocked",
    };
    Decision { verdict, feed }
}

/// Decides about text copied from a Space to the Mac's clipboard, which every app on the Mac can
/// read.
///
/// So this asks even when the Space's setting is *Allow*, until the user has chosen "always allow"
/// for it. Some Spaces ask every time ([`Settings::mac_asks`]).
fn to_the_mac(from: (&Endpoint, Option<&Settings>), rules: &Rules) -> Decision {
    // A Space that is not known any more is blocked.
    let out = from.1.map_or(Verdict::Block, |s| s.paste_out);
    let asks = from.1.is_none_or(|s| s.mac_asks || s.persona);
    if out == Verdict::Block {
        Decision {
            verdict: Verdict::Block,
            feed: "feed.paste.blocked",
        }
    } else if !asks && rules.contains(Kind::Paste, from.0, &Endpoint::Mac) {
        Decision {
            verdict: Verdict::Allow,
            feed: "feed.paste.mac",
        }
    } else {
        Decision {
            verdict: Verdict::Ask,
            feed: "feed.paste.macAsked",
        }
    }
}

/// Where a link clicked in a Space opens (PO-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkTarget {
    /// In the Space it was clicked in.
    Here,
    /// In a new throwaway Space; two links never share one.
    NewThrowaway,
}

/// Decides where a link opens.
///
/// `rule` is the Space's rule "Open links in a new throwaway". It is the user's answer, so nothing
/// is asked. It only moves `http` and `https` links; every other link stays in the Space.
pub fn link(rule: bool, url: &str) -> LinkTarget {
    let web = url
        .split_once(':')
        .is_some_and(|(s, _)| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"));
    if rule && web {
        LinkTarget::NewThrowaway
    } else {
        LinkTarget::Here
    }
}

/// Decides about sending a file from a Space to a new throwaway.
///
/// It is refused if files may not leave the Space. Otherwise the Mac asks every time, whatever the
/// settings would allow, because the user opens the copy as something they do not trust.
pub fn file_to_throwaway(from: &Settings) -> Decision {
    match from.files {
        Verdict::Block => Decision {
            verdict: Verdict::Block,
            feed: "feed.file.blocked",
        },
        _ => Decision {
            verdict: Verdict::Ask,
            feed: "feed.file.asked",
        },
    }
}
