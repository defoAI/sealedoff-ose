// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides what an assistant may see and change. An assistant is a program on the Mac, such as
//! Claude Code, that works SealedOff for the user.
//!
//! An assistant may not learn that hidden Spaces exist: personas, throwaways, and Spaces that are
//! being set up. Many answers here are therefore given as if those Spaces were not there. A change
//! that makes a Space less protected needs the user's yes. Whether a change does is judged on the
//! settings in force **and** on those stored, because a Space held offline by one setting may store
//! a looser one that would count on the day it goes online.
//!
//! How it works:
//! - `seen` and the functions that use it decide which Spaces, templates and jobs an assistant may
//!   know of.
//! - [`Wanted`] is what it asks for, and [`Differs`] is one difference that would make.
//! - `fits` refuses what a kind of Space cannot have, and `as_wanted` applies a request to a
//!   record.
//!
//! Where it fits:
//! - `change.rs` plans and makes the changes, `door.rs` keeps who may connect, and `names.rs` finds
//!   names that could be mistaken for another.
//! - Called by `crates/host/src/control`, which speaks with `sealedoff-ask`, the program an
//!   assistant starts.
//! - The words and fields of a request are in `crates/control`.

mod change;
mod door;
mod names;

pub use crate::sealed::AppChoices;
pub use change::{ChangeError, NewSpace, Websites};
pub use door::{Door, NotAsked, Said};
use names::{alike, looks_like, plainly_written};
pub use names::{names_alike, numbered_like};

use crate::appliances::Internet;
use crate::kinds::Kind;
use crate::look::{same_name, Color, Symbol};
use crate::microphone::{may_listen, Microphone};
use crate::{Applied, EngineError, SpaceManager, SpaceRecord};
use sealedoff_policy::{Network, Unlock, Verdict};
use serde::{Deserialize, Serialize};

/// What assistants did to a Space: whether one named it, and whether the user has seen a Space that
/// one made.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByAssistant {
    /// An assistant gave the Space its present name. False again once the user types another.
    #[serde(default)]
    pub named: bool,
    /// The Space was shown to the user, so it may start.
    #[serde(default)]
    pub shown: bool,
}

/// The settings an assistant asks for. `None` leaves a setting as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    /// How far the Space gets on the internet: anywhere, to listed websites, or nowhere.
    pub internet: Option<Network>,
    /// The whole new list of websites, not only additions.
    pub websites: Option<Vec<String>>,
    /// How it gets there: directly, or through Pi-hole or Tor.
    pub connection: Option<Internet>,
    pub copying_out: Option<Verdict>,
    pub files: Option<Verdict>,
    pub microphone: Option<Microphone>,
    pub sound: Option<bool>,
    pub security_keys: Option<bool>,
    pub drives: Option<bool>,
    /// How the Space opens.
    pub unlock: Option<Unlock>,
    pub keep_running: Option<bool>,
    pub name: Option<String>,
    pub color: Option<Color>,
    pub symbol: Option<Symbol>,
}

/// The names of the settings, as an assistant and the question to the user use them
/// ([`Differs::field`]). The code always uses these constants: a misspelt string in a `match` would
/// skip a question without any error.
mod field {
    pub const INTERNET: &str = "internet";
    pub const WEBSITES: &str = "websites";
    pub const CONNECTION: &str = "connection";
    pub const COPYING_OUT: &str = "copying_out";
    pub const FILES: &str = "files";
    pub const MICROPHONE: &str = "microphone";
    pub const SOUND: &str = "sound";
    pub const SECURITY_KEYS: &str = "security_keys";
    pub const DRIVES: &str = "drives";
    pub const KEEP_RUNNING: &str = "keep_running";
    pub const UNLOCK: &str = "unlock";
    pub const NAME: &str = "name";
    pub const COLOR: &str = "color";
    pub const SYMBOL: &str = "symbol";
    pub const ERASE_EACH_TIME: &str = "erase_each_time";
}

/// One setting that would change, with its values in the words of the table of what an assistant
/// may change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Differs {
    pub field: &'static str,
    pub from: String,
    pub to: String,
    /// For the list of websites: the names that are added and removed.
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Whether the user must agree, because the setting gets looser or takes back something they
    /// chose.
    pub needs_yes: bool,
    /// What else ends because of this change. The user is told.
    pub ends: Vec<Ends>,
}

/// Something else that ends because of a change to a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ends {
    KeepRunning,
    /// An *Always allow* rule for what is copied out of the Space.
    AlwaysCopy,
    /// An *Always allow* rule for files.
    AlwaysFiles,
    /// The use of a device: one that is connected to the Space now goes back to the Mac.
    Device,
}

/// Returns how far a Space gets on the internet, in the table's words.
pub fn network_word(n: Network) -> &'static str {
    match n {
        Network::None => "none",
        Network::Allowlist => "listed",
        Network::Direct => "any",
    }
}

/// Returns what happens to a crossing, in the table's words.
pub fn verdict_word(v: Verdict) -> &'static str {
    match v {
        Verdict::Block => "block",
        Verdict::Ask => "ask",
        Verdict::Allow => "allow",
    }
}

/// Returns how a Space opens, in the table's words.
pub fn unlock_word(u: Unlock) -> &'static str {
    match u {
        Unlock::TouchIdEveryOpen => "touch-id-every-time",
        Unlock::WithSealedOff => "touch-id-once",
        Unlock::OwnPassword => "own-password",
    }
}

/// Returns how a Space connects to the internet, in the table's words; "none" when it never does.
pub fn connection_word(i: &Internet) -> &'static str {
    use crate::appliances::ApplianceKind::*;
    match i {
        Internet::Normal => "normal",
        Internet::Off | Internet::Airgapped => "none",
        Internet::Through(k) => match k.as_slice() {
            [Tor] => "tor",
            [PiHole] => "pihole",
            [Vpn] => "vpn",
            _ => "several",
        },
    }
}

/// Returns *yes* or *no* as the table spells it.
fn yes_word(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

/// Orders the network settings from strict to loose, so that two can be compared.
fn network_rank(n: Network) -> u8 {
    match n {
        Network::None => 0,
        Network::Allowlist => 1,
        Network::Direct => 2,
    }
}

/// Orders the verdicts from strict to loose, so that two can be compared.
fn verdict_rank(v: Verdict) -> u8 {
    match v {
        Verdict::Block => 0,
        Verdict::Ask => 1,
        Verdict::Allow => 2,
    }
}

/// Returns whether `list` already lets `name` through, itself or as a part of a name on it.
pub fn covered(list: &[String], name: &str) -> bool {
    list.iter().any(|l| {
        name == l
            || name
                .strip_suffix(l.as_str())
                .is_some_and(|r| r.ends_with('.'))
    })
}

/// Returns whether an assistant may know that this Space exists.
pub fn seen(r: &SpaceRecord) -> bool {
    !(r.is_persona() || r.persona.is_some() || r.throwaway || r.setup || r.protection.persona)
}

/// Returns whether the Space's list of websites is withheld from assistants: always if
/// `hide_details` is set, and otherwise when the Space does not show the Mac's own address to
/// websites, because then its list would tell where it goes.
pub fn list_withheld(r: &SpaceRecord, hide_details: bool) -> bool {
    hide_details || !r.internet.own_address()
}

impl SpaceManager {
    /// Notes a line about an assistant in the Audit log: `key` says what happened, and `space` in
    /// which Space, if in one.
    pub fn note_assistant(&self, key: &str, space: Option<&str>) {
        let to = space.map_or(crate::Endpoint::Mac, |s| crate::Endpoint::Space(s.into()));
        self.note_or_say(key, crate::Endpoint::Mac, to, None, None);
    }

    /// Returns the Spaces an assistant may know of.
    pub fn seen_spaces(&self) -> impl Iterator<Item = &SpaceRecord> {
        self.spaces().filter(|r| seen(r))
    }

    /// Returns the id that an assistant is given for something of the kind `what` (such as "space")
    /// that the engine calls `id`. It is the same each time, and shows nothing of the engine's id,
    /// which can hold a name the user has since changed or one from a stranger's file. `None` when
    /// there is no integrity key to compute it with.
    pub fn told_as(&self, what: &str, id: &str) -> Option<String> {
        let t = self
            .root
            .tag("assistants/id", format!("{what}/{id}").as_bytes())?;
        Some(format!("{what}-{}", t.get(..8)?))
    }

    /// Finds the Space an assistant means by `said`: the id it was given, or a name that only one
    /// of the Spaces it may know of has.
    pub fn meant_space(&self, said: &str) -> Option<&SpaceRecord> {
        if let Some(r) = self
            .seen_spaces()
            .find(|r| self.told_as("space", &r.id).as_deref() == Some(said))
        {
            return Some(r);
        }
        let mut named = self.seen_spaces().filter(|r| same_name(&r.name, said));
        named.next().filter(|_| named.next().is_none())
    }

    /// Returns whether an assistant may give a Space the name `name`. The name must keep the rules
    /// for names in a Space file from a stranger, and must not look like the name of any other
    /// Space, even one hidden from the assistant. `but` is the Space being renamed, whose own name
    /// does not count.
    pub fn name_for_assistant(&self, name: &str, but: Option<&str>) -> bool {
        let like = looks_like(name);
        sealedoff_spacefile::words::name(name, crate::look::MAX_NAME)
            && plainly_written(name)
            && !like[0].is_empty()
            && !self
                .spaces()
                .filter(|r| Some(r.id.as_str()) != but)
                .any(|r| alike(&looks_like(&r.name), &like))
            && !self.copying.values().any(|n| alike(&looks_like(n), &like))
    }

    /// Returns whether an assistant may know of template `id`: SealedOff's own, or one that a Space
    /// it may know of uses. The answer is the same for a template that no Space uses and one that
    /// only a hidden Space uses, so it does not reveal the hidden Space.
    pub fn seen_template(&self, id: &str) -> bool {
        self.template(id).is_ok_and(|t| t.stock) || self.template_used_in_sight(id)
    }

    /// Returns whether a Space that an assistant may know of uses template `id`. News about any
    /// other template could reveal that a hidden Space exists.
    pub fn template_used_in_sight(&self, id: &str) -> bool {
        self.seen_spaces()
            .any(|r| r.template.as_deref() == Some(id))
    }

    /// Returns whether an assistant may know of a job on `template` for `spaces`: it may if it may
    /// know of one of those Spaces. A job may list no Space, because the template has none or only
    /// throwaways and Spaces being set up. Then the job tells something about the template, and
    /// [`Self::template_used_in_sight`] decides.
    pub fn job_in_sight(&self, template: &str, spaces: &[String]) -> bool {
        match spaces {
            [] => self.template_used_in_sight(template),
            all => all.iter().any(|s| self.space(s).is_some_and(seen)),
        }
    }

    /// Returns whether no other Space that an assistant may know of has `color` with `symbol`. A
    /// hidden Space is not counted, because the answer would reveal it. `but` is a Space that does
    /// not count.
    pub fn look_is_free(&self, color: Color, symbol: Symbol, but: Option<&str>) -> bool {
        !self.seen_spaces().any(|r| {
            Some(r.id.as_str()) != but
                && r.color == color
                && r.symbol.unwrap_or(r.kind.defaults().symbol) == symbol
        })
    }

    /// Chooses a colour and symbol that no Space an assistant may know of has. Hidden Spaces are
    /// left out, because the choice would reveal them. `None` if there is no free one.
    fn look_for(
        &self,
        kind: Kind,
        color: Option<Color>,
        symbol: Option<Symbol>,
    ) -> Option<(Color, Symbol)> {
        let d = kind.defaults();
        let s = symbol.unwrap_or(d.symbol);
        if let Some(c) = color {
            return self.look_is_free(c, s, None).then_some((c, s));
        }
        let shown = |c: Color| self.seen_spaces().any(|r| r.color == c);
        let first = (!shown(d.color)).then_some(d.color);
        let rest = Color::ALL.into_iter().filter(|c| *c != Color::Red);
        let unused = rest.clone().filter(|c| !shown(*c));
        first
            .into_iter()
            .chain(unused)
            .chain(rest)
            .find(|c| self.look_is_free(*c, s, None))
            .map(|c| (c, s))
    }

    /// Checks that a Space like `r` can have the settings `w` at all. What its kind cannot have is
    /// refused before anything is changed.
    fn fits(&self, r: &SpaceRecord, w: &Wanted) -> Result<(), EngineError> {
        let not = |why: &'static str| Err(EngineError::NotForThisSpace(why));
        // An airgapped Space has no internet, and no choice about it.
        if r.airgapped() {
            if w.internet.is_some() || w.websites.is_some() || w.connection.is_some() {
                return Err(EngineError::Airgapped(r.name.clone()));
            }
            // Nothing may go in or out of an airgapped Space. Asking to keep it that way is
            // allowed.
            let opens = |v: Option<Verdict>| v.is_some_and(|v| v != Verdict::Block);
            let on = [w.sound, w.security_keys, w.drives].contains(&Some(true));
            if on || opens(w.copying_out) || opens(w.files) {
                return not("nothing goes in or out of it");
            }
        }
        // Refuse devices, the microphone or a connection that this kind of Space cannot have.
        let d = (w.security_keys == Some(true), w.drives == Some(true));
        if (r.is_mac() && (d.0 || d.1)) || (r.disposable && d.0) {
            return not("not for this kind of Space");
        }
        if w.microphone.is_some() && may_listen(r).is_none() {
            return Err(EngineError::NoMicrophone(r.id.clone()));
        }
        match &w.connection {
            Some(Internet::Normal) | None => {}
            Some(Internet::Through(_)) if r.is_mac() => {
                return Err(EngineError::MacNoAppliances(r.name.clone()))
            }
            Some(Internet::Through(k)) if k.is_empty() => return not("not this way"),
            Some(i @ Internet::Through(k))
                if !k.contains(&crate::appliances::ApplianceKind::Vpn) =>
            {
                i.check()?
            }
            Some(_) => return not("not this way"),
        }
        if w.websites
            .as_ref()
            .is_some_and(|l| l.len() > sealedoff_protocol::MAX_RULE_NAMES)
        {
            return Err(EngineError::TooMany(field::WEBSITES));
        }
        // Only the user may set a crossing to *Allow* or give a Space a password of its own.
        if w.copying_out == Some(Verdict::Allow)
            || w.files == Some(Verdict::Allow)
            || w.unlock == Some(Unlock::OwnPassword)
        {
            return not("not this way");
        }
        Ok(())
    }

    /// Returns the record `r` with the settings `w` applied. This changes only the record:
    /// connecting a running Space differently, and storing its key differently, is up to the
    /// caller.
    fn as_wanted(r: &SpaceRecord, w: &Wanted) -> SpaceRecord {
        let mut n = r.clone();
        if let Some(v) = w.internet {
            n.protection.network = v;
            // The record can also say *No internet* as the way to connect, which would keep the
            // Space offline.
            if n.internet == Internet::Off {
                n.internet = Internet::Normal;
            }
        }
        if let Some(l) = &w.websites {
            n.allowlist = l.clone();
        }
        if let Some(c) = &w.connection {
            n.internet = c.clone();
        }
        if let Some(v) = w.copying_out {
            n.protection.paste_out = v;
        }
        if let Some(v) = w.files {
            n.protection.files = v;
        }
        if let Some(m) = w.microphone {
            n.microphone = Some(m);
        }
        if let Some(on) = w.sound {
            n.protection.sound = on;
        }
        if let Some(on) = w.security_keys {
            n.protection.devices.keys = on;
        }
        if let Some(on) = w.drives {
            n.protection.devices.drives = on;
        }
        if let Some(on) = w.keep_running {
            n.keep_running = on;
        }
        if let Some(u) = w.unlock {
            n.opens = Some(u);
        }
        if let Some(s) = &w.name {
            n.name = s.clone();
        }
        if let Some(c) = w.color {
            n.color = c;
        }
        if let Some(s) = w.symbol {
            n.symbol = Some(s);
        }
        n
    }

    /// Records that the user has seen Space `id`, which an assistant made. It may start from now
    /// on.
    pub fn assistant_space_shown(&mut self, id: &str) -> Result<(), EngineError> {
        let before = self.record(id)?.clone();
        if let Some(b) = self
            .spaces_mut()
            .get_mut(id)
            .and_then(|r| r.by_assistant.as_mut())
        {
            b.shown = true;
        }
        self.save_change(id, before)
    }

    /// Returns whether Space `id` was made by an assistant and has not been shown to the user yet.
    pub fn not_shown_yet(&self, id: &str) -> bool {
        self.record(id)
            .is_ok_and(|r| r.by_assistant.as_ref().is_some_and(|b| !b.shown))
    }
}
