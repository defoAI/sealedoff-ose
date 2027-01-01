// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Plans and makes the changes that an assistant asks for: to a Space's settings, or a new Space.
//!
//! An assistant is a program on the Mac, such as Claude Code. It may make a Space stricter by
//! itself. Whatever makes a Space less protected, or takes back something the user chose, needs the
//! user's yes.
//!
//! How it works:
//! 1. `would_change` and `making` compare what is asked with what there is, and return each
//!    difference ([`Differs`]) with whether it needs a yes.
//! 2. The app shows the user those that need one.
//! 3. `change_as` and `make_as` compare again, and refuse if anything has changed since. Then the
//!    whole change is made, or none of it.
//!
//! Where it fits:
//! - Called by `crates/host/src/control`, which receives an assistant's requests.
//! - The types and what an assistant may see are in `assistants/mod.rs`.

use super::*;

/// A new Space that an assistant asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSpace {
    pub name: String,
    pub kind: Kind,
    pub template: String,
    pub airgapped: bool,
    /// Whether it forgets its files each time it stops. `None` leaves this to the kind.
    pub erase_each_time: Option<bool>,
    pub wanted: Wanted,
}

/// What to do with the websites an assistant names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Websites {
    /// Add to, or remove from, the list of websites the Space may reach.
    Add,
    Remove,
    /// Add to, or remove from, the websites the Space may never reach.
    Block,
    Unblock,
}

/// Why a change an assistant asked for was not made. No part of it was made.
#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    /// The Space has changed since this was planned or agreed to, or the request now needs the
    /// user's yes and none was given.
    #[error("it changed meanwhile")]
    Meanwhile,
    /// Another Space has that colour with that symbol.
    #[error("that look is not free")]
    Look,
    #[error(transparent)]
    Engine(#[from] EngineError),
}

/// Returns the error that says why the Space `r`, with the settings asked for, can't keep running.
fn cannot_keep_running(r: &SpaceRecord) -> EngineError {
    use crate::keeprunning::NotAllowed;
    let why = match r.disposable {
        true => NotAllowed::Forgets,
        false => NotAllowed::Asks,
    };
    EngineError::CannotKeepRunning(r.name.clone(), why)
}

/// Returns the mark for a Space that the user made or has seen, which an assistant is about to
/// rename.
fn shown() -> ByAssistant {
    ByAssistant {
        named: false,
        shown: true,
    }
}

/// Returns whether a Space that goes from the way `was` to the way `now` comes online, or loses Tor
/// or its VPN. The other gateways hide nothing from anybody.
fn less_between(was: &Internet, now: &Internet) -> bool {
    use crate::appliances::ApplianceKind::{Tor, Vpn};
    let hides = |i: &Internet, k| matches!(i, Internet::Through(all) if all.contains(&k));
    match (was, now) {
        (_, Internet::Off | Internet::Airgapped) => false,
        (Internet::Off | Internet::Airgapped, _) => true,
        _ => [Tor, Vpn]
            .into_iter()
            .any(|k| hides(was, k) && !hides(now, k)),
    }
}

impl SpaceManager {
    /// Returns what `w` would change in Space `id`: every setting that differs, and whether the
    /// user must agree to it. Fails if the Space cannot have what is asked. `hide_details` keeps
    /// the list of websites from the assistant.
    pub fn would_change(
        &self,
        id: &str,
        w: &Wanted,
        hide_details: bool,
    ) -> Result<Vec<Differs>, EngineError> {
        let r = self.record(id)?;
        self.fits(r, w)?;
        let n = Self::as_wanted(r, w);
        if n.keep_running && w.keep_running == Some(true) {
            let opens = n.opens.unwrap_or(n.settings().unlock);
            if n.disposable || r.own.is_some() || !opens.may_keep_running() {
                return Err(cannot_keep_running(&n));
            }
        }
        if w.unlock.is_some() && r.own.is_some() {
            return Err(EngineError::OwnPasswordFirst(r.name.clone()));
        }
        let withheld = list_withheld(r, hide_details);
        let mut out = self.differences(r, &n);
        // If the list of websites is withheld from assistants, no answer may show what is on it. A
        // new list then always needs a yes, even when it is the same as the present one.
        if withheld && w.websites.is_some() {
            out.retain(|d| d.field != field::WEBSITES);
            out.push(Differs {
                field: field::WEBSITES,
                from: String::new(),
                to: String::new(),
                added: w.websites.clone().unwrap_or_default(),
                removed: Vec::new(),
                needs_yes: true,
                ends: Vec::new(),
            });
        }
        // Find what else would end with each change: an *Always allow* rule, a device in use, or
        // keeping the Space running.
        let me = crate::Endpoint::Space(id.into());
        let ruled = |k: sealedoff_policy::Kind| {
            self.always_rules()
                .iter()
                .any(|(kind, from, _)| *kind == k && *from == me)
        };
        let device = self.device_of(id).is_some();
        // Only a setting that is blocked or turned off ends the use of a device; a looser one does
        // not.
        let stops = |to: &str| to == verdict_word(Verdict::Block) || to == yes_word(false);
        for d in &mut out {
            let ends = match d.field {
                field::COPYING_OUT => {
                    (ruled(sealedoff_policy::Kind::Paste)).then_some(Ends::AlwaysCopy)
                }
                field::FILES => (ruled(sealedoff_policy::Kind::File)).then_some(Ends::AlwaysFiles),
                field::UNLOCK => (r.keep_running
                    && !n.opens.unwrap_or(n.settings().unlock).may_keep_running())
                .then_some(Ends::KeepRunning),
                _ => None,
            };
            d.ends.extend(ends);
            let held = matches!(d.field, field::FILES | field::SECURITY_KEYS | field::DRIVES);
            if held && device && stops(&d.to) {
                d.ends.push(Ends::Device);
            }
            d.needs_yes |= !d.ends.is_empty()
                || (held && device)
                || (d.field == field::UNLOCK && r.keep_running);
        }
        Ok(out)
    }

    /// Returns what of `w` would protect Space `id` less than now. The user is asked about that before
    /// the app may change it, and about nothing that is stricter.
    ///
    /// Unlike [`Self::would_change`] it knows no limits of its own: what the Space can't have is refused
    /// by the change itself.
    pub fn would_loosen(&self, id: &str, w: &Wanted) -> Result<Vec<Differs>, EngineError> {
        let r = self.record(id)?;
        Ok(self.looser_than(r, &Self::as_wanted(r, w)))
    }

    /// Returns the settings of `n` that protect it less than those of `r`.
    pub(crate) fn looser_than(&self, r: &SpaceRecord, n: &SpaceRecord) -> Vec<Differs> {
        let mut out = self.differences(r, n);
        out.retain(|d| match d.field {
            field::CONNECTION => less_between(&r.internet, &n.internet),
            // Turning it off only makes the Space close sooner.
            field::KEEP_RUNNING => n.keep_running,
            field::NAME | field::COLOR | field::SYMBOL => false,
            _ => d.needs_yes,
        });
        out
    }

    /// Returns the settings in which `n` differs from `r`, in the table's order.
    fn differences(&self, r: &SpaceRecord, n: &SpaceRecord) -> Vec<Differs> {
        let mut out = Vec::new();
        let mut add = |name, from: String, to: String, needs_yes| {
            out.push(Differs {
                field: name,
                from,
                to,
                added: Vec::new(),
                removed: Vec::new(),
                needs_yes,
                ends: Vec::new(),
            })
        };
        let (was, now) = (r.settings(), n.settings());
        // A change is looser if either the setting in force or the stored setting becomes looser.
        let looser = |a: u8, b: u8, stored_a: u8, stored_b: u8| b > a || stored_b > stored_a;
        if was.network != now.network || r.protection.network != n.protection.network {
            add(
                field::INTERNET,
                network_word(was.network).into(),
                network_word(now.network).into(),
                looser(
                    network_rank(was.network),
                    network_rank(now.network),
                    network_rank(r.protection.network),
                    network_rank(n.protection.network),
                ),
            );
        }
        if r.internet != n.internet {
            add(
                field::CONNECTION,
                connection_word(&r.internet).into(),
                connection_word(&n.internet).into(),
                true,
            );
        }
        let crossing = |a: Verdict, b: Verdict, sa: Verdict, sb: Verdict| {
            looser(
                verdict_rank(a),
                verdict_rank(b),
                verdict_rank(sa),
                verdict_rank(sb),
            )
        };
        let (p, q) = (&r.protection, &n.protection);
        if was.paste_out != now.paste_out || p.paste_out != q.paste_out {
            let up = crossing(was.paste_out, now.paste_out, p.paste_out, q.paste_out);
            add(
                field::COPYING_OUT,
                verdict_word(was.paste_out).into(),
                verdict_word(now.paste_out).into(),
                up,
            );
        }
        if was.files != now.files || p.files != q.files {
            let up = crossing(was.files, now.files, p.files, q.files);
            add(
                field::FILES,
                verdict_word(was.files).into(),
                verdict_word(now.files).into(),
                up,
            );
        }
        let mic = |r: &SpaceRecord| match may_listen(r) {
            Some(Microphone::Ask) => "ask",
            _ => "block",
        };
        if mic(r) != mic(n) {
            add(
                field::MICROPHONE,
                mic(r).into(),
                mic(n).into(),
                mic(n) == "ask",
            );
        }
        for (name, a, b) in [
            (field::SOUND, p.sound, q.sound),
            (field::SECURITY_KEYS, p.devices.keys, q.devices.keys),
            (field::DRIVES, p.devices.drives, q.devices.drives),
            (field::KEEP_RUNNING, r.keep_running, n.keep_running),
        ] {
            if a != b {
                // The user chose to keep the Space running, so turning that off needs their yes as
                // well.
                let yes = b || name == field::KEEP_RUNNING;
                add(name, yes_word(a).into(), yes_word(b).into(), yes);
            }
        }
        let opens = |r: &SpaceRecord| match r.own {
            Some(_) => Unlock::OwnPassword,
            None => r.opens.unwrap_or(r.settings().unlock),
        };
        if opens(r) != opens(n) {
            add(
                field::UNLOCK,
                unlock_word(opens(r)).into(),
                unlock_word(opens(n)).into(),
                opens(n) != Unlock::TouchIdEveryOpen,
            );
        }
        if r.name != n.name {
            add(field::NAME, r.name.clone(), n.name.clone(), true);
        }
        if r.color != n.color {
            add(
                field::COLOR,
                r.color.key().into(),
                n.color.key().into(),
                true,
            );
        }
        if r.symbol != n.symbol {
            let of = |r: &SpaceRecord| r.symbol.unwrap_or(r.kind.defaults().symbol).key();
            add(field::SYMBOL, of(r).into(), of(n).into(), true);
        }
        let mut sorted = (r.allowlist.clone(), n.allowlist.clone());
        sorted.0.sort();
        sorted.1.sort();
        if sorted.0 != sorted.1 {
            // Going from any website to a list is always stricter, whatever is on the list,
            // provided the stored setting allowed any website too.
            let from_any = was.network == Network::Direct && p.network == Network::Direct;
            let to_list = q.network != Network::Direct;
            let new = |l: &[String], than: &[String]| -> Vec<String> {
                l.iter().filter(|x| !covered(than, x)).cloned().collect()
            };
            let added = new(&n.allowlist, &r.allowlist);
            // A website on the list can be an exception to what is blocked for every Space, so the rules
            // themselves are compared too.
            let opens = sealedoff_firewall::opened(&self.rules_of(r), &self.rules_of(n)).any;
            out.push(Differs {
                field: field::WEBSITES,
                from: r.allowlist.len().to_string(),
                to: n.allowlist.len().to_string(),
                ends: Vec::new(),
                needs_yes: opens || !(added.is_empty() || (from_any && to_list)),
                removed: r
                    .allowlist
                    .iter()
                    .filter(|x| !n.allowlist.contains(x))
                    .cloned()
                    .collect(),
                added,
            });
        }
        out
    }

    /// Changes all of Space `id`'s settings that `w` names, or none. `agreed` holds the differences
    /// that the user agreed to, or that need no yes. If the differences are no longer the same, the
    /// change is refused.
    ///
    /// Everything that can fail comes first: the check of how the Space may open, the *Always
    /// allow* rules that end, and the record, in one write. An error leaves every setting as it
    /// was. If the record cannot be written and then the rules cannot be written back either, the
    /// disk may lack an *Always allow* rule it had before, but never has one more.
    pub fn change_as(
        &mut self,
        id: &str,
        w: &Wanted,
        agreed: &[Differs],
        hide_details: bool,
    ) -> Result<Applied, ChangeError> {
        let now = self.would_change(id, w, hide_details)?;
        if now != agreed {
            return Err(ChangeError::Meanwhile);
        }
        // A new name or look must be free.
        let before = self.record(id)?.clone();
        if w.name.is_some() || w.color.is_some() || w.symbol.is_some() {
            let n = Self::as_wanted(&before, w);
            if w.name
                .as_deref()
                .is_some_and(|s| !self.name_for_assistant(s, Some(id)))
            {
                return Err(EngineError::SpaceName.into());
            }
            let symbol = n.symbol.unwrap_or(n.kind.defaults().symbol);
            if (n.color, n.symbol) != (before.color, before.symbol)
                && !self.look_is_free(n.color, symbol, Some(id))
            {
                return Err(ChangeError::Look);
            }
        }
        // First the change of how the Space opens, which may be refused.
        if let Some(u) = w.unlock.filter(|u| self.opens(id).ok() != Some(*u)) {
            self.may_set_opens(id, u)?;
        }
        let mut n = Self::as_wanted(&before, w);
        if w.name.is_some() {
            n.by_assistant.get_or_insert_with(shown).named = true;
        }
        // Look only at settings that differ. A setting given with its present value changes
        // nothing, and so must not end any *Always allow* rule.
        let changed = |f: &str| agreed.iter().any(|d| d.field == f);
        let kinds: Vec<_> = [
            (field::COPYING_OUT, sealedoff_policy::Kind::Paste),
            (field::FILES, sealedoff_policy::Kind::File),
        ]
        .into_iter()
        .filter_map(|(f, k)| changed(f).then_some(k))
        .collect();
        // End the rules that no longer hold and write the record; undo both if writing fails.
        let settings = n.settings();
        let rules = self.rules.clone();
        let ended = self.end_always(id, &settings, &kinds)?;
        self.spaces_mut().insert(id.into(), n.clone());
        let keeps_no_more = self.keep_running_off(id);
        if let Err(e) = self.save() {
            self.spaces_mut().insert(id.into(), before);
            if !ended.is_empty() {
                self.rules = rules;
                self.write_back("rules", Self::save_rules);
            }
            return Err(e.into());
        }
        // The change is saved. Now apply each setting to the running Space; from here on nothing
        // can fail the change.
        if let Err(e) = self.note_ended(ended) {
            crate::error::say(format_args!("{id}: not in the log: {}", e.for_log()));
        }
        if keeps_no_more {
            self.kept_no_more(id);
        }
        let was = before.settings();
        let mut applied = Applied::Now;
        self.sound_follows(id);
        self.device_follows_settings(id);
        if n.internet != before.internet {
            applied = self.internet_follows(id);
        }
        let device = was.network == Network::None
            && settings.network != Network::None
            && self.waits_for_network(id);
        let record = self.record(id)?.clone();
        if let Applied::NetworkDeviceOnNextStart = self.apply_network(&record, device) {
            applied = Applied::NetworkDeviceOnNextStart;
        }
        if let Some(m) = w.microphone.filter(|_| changed(field::MICROPHONE)) {
            self.microphone_follows(id, m);
        }
        Ok(applied)
    }

    /// Makes the Space an assistant asks for, as a whole or not at all. `yes` says whether the user
    /// agreed to it. Without that, [`Self::making_needs_yes`] must say that no yes is needed.
    pub fn make_as(&mut self, new: &NewSpace, yes: bool) -> Result<SpaceRecord, ChangeError> {
        if !self.name_for_assistant(&new.name, None) {
            return Err(EngineError::SpaceName.into());
        }
        if !yes && self.making_needs_yes(new)? {
            return Err(ChangeError::Meanwhile);
        }
        // Make a Space of the kind asked for, then give it the settings asked for.
        let (color, symbol) = self
            .look_for(new.kind, new.wanted.color, new.wanted.symbol)
            .ok_or(ChangeError::Look)?;
        let made = self.create_space(crate::SpaceChoices {
            name: Some(&new.name),
            template: &new.template,
            color: Some(color),
            symbol: Some(symbol),
            airgapped: new.airgapped,
            ..crate::SpaceChoices::of(new.kind)
        })?;
        let id = made.id.clone();
        let done = (|| {
            // Put the new record together.
            let mut n = Self::as_wanted(&made, &new.wanted);
            n.disposable = new.erase_each_time.unwrap_or(made.disposable);
            n.by_assistant = Some(ByAssistant {
                named: true,
                shown: false,
            });
            self.fits(&n, &new.wanted)?;
            let opens = n.opens.unwrap_or(n.settings().unlock);
            if n.keep_running && (n.disposable || !opens.may_keep_running()) {
                return Err(cannot_keep_running(&n));
            }
            self.spaces_mut().insert(id.clone(), n.clone());
            self.save()?;
            Ok(n)
        })();
        // If that failed, delete the Space again.
        if done.is_err() {
            if let Err(e) = self.delete(&id) {
                crate::error::say(format_args!(
                    "{id}: what was made of it was not taken away: {}",
                    e.for_log()
                ));
            }
        }
        Ok(done?)
    }

    /// Returns the record of the Space `new` asks for, without making it.
    pub fn as_made(&self, new: &NewSpace) -> SpaceRecord {
        let mut r = Self::as_wanted(&self.as_its_kind(new), &new.wanted);
        r.disposable = new.erase_each_time.unwrap_or(r.disposable);
        r
    }

    /// Returns how the Space `new` asks for would differ from what a Space of its kind starts with.
    pub fn making(&self, new: &NewSpace) -> Result<Vec<Differs>, EngineError> {
        let start = self.as_its_kind(new);
        let mut n = Self::as_wanted(&start, &new.wanted);
        (n.name, n.color, n.symbol) = (start.name.clone(), start.color, start.symbol);
        self.fits(&start, &new.wanted)?;
        let mut out = self.differences(&start, &n);
        let lists = start.settings().network == Network::Allowlist;
        for d in &mut out {
            // A kind that may reach only listed websites starts with an empty list, which is of no
            // use. A new Space holds nothing yet that could leak to the websites added, so filling
            // the list needs no yes.
            if d.field == field::WEBSITES && lists && n.settings().network == Network::Allowlist {
                d.needs_yes = false;
            }
        }
        if let Some(on) = new.erase_each_time.filter(|on| *on != start.disposable) {
            out.push(Differs {
                field: field::ERASE_EACH_TIME,
                from: yes_word(start.disposable).into(),
                to: yes_word(on).into(),
                added: Vec::new(),
                removed: Vec::new(),
                needs_yes: !on,
                ends: Vec::new(),
            });
        }
        Ok(out)
    }

    /// How many Spaces made by assistants may be waiting for the user's first look before another
    /// one needs a yes.
    pub const UNSEEN: usize = 5;

    /// Returns whether the user must agree before the Space `new` is made.
    pub fn making_needs_yes(&self, new: &NewSpace) -> Result<bool, EngineError> {
        Ok(self.unseen_by_assistants() >= Self::UNSEEN
            || self.template(&new.template)?.current.data.is_some()
            || self.making(new)?.iter().any(|d| d.needs_yes))
    }

    /// Returns how many Spaces made by assistants the user has not looked at yet. From
    /// [`Self::UNSEEN`] on, the next one needs a yes even if it is no looser than its kind.
    pub fn unseen_by_assistants(&self) -> usize {
        self.spaces()
            .filter(|r| r.by_assistant.as_ref().is_some_and(|b| !b.shown))
            .count()
    }

    /// Returns the record that a Space of `new`'s kind starts with, before anything the assistant
    /// asked for is applied.
    fn as_its_kind(&self, new: &NewSpace) -> SpaceRecord {
        let d = new.kind.defaults();
        let mut r = SpaceRecord::new(
            String::new(),
            new.name.clone(),
            new.kind,
            d.level,
            d.color,
            d.symbol,
        );
        r.disposable = d.disposable;
        if let Some(on) = self.new_spaces_sound().filter(|_| !new.airgapped) {
            r.protection.sound = on;
        }
        r.internet = if new.airgapped {
            Internet::Airgapped
        } else {
            Internet::Normal
        };
        r
    }

    /// Changes Space `id`'s list of allowed websites or its blocked ones, as `to` says. It applies
    /// at once.
    pub fn change_websites(
        &mut self,
        id: &str,
        names: &[String],
        to: Websites,
    ) -> Result<(), EngineError> {
        let r = self.record(id)?;
        if r.airgapped() {
            return Err(EngineError::Airgapped(r.name.clone()));
        }
        match to {
            Websites::Add => {
                let mut list = r.allowlist.clone();
                list.extend(names.iter().filter(|n| !r.allowlist.contains(n)).cloned());
                self.set_allowlist(id, list)
            }
            Websites::Remove => {
                // Only exact entries are removed. A listed name also allows every name under it, so
                // asking to remove a subdomain of an entry that stays changes nothing and is no
                // error.
                let mut list = r.allowlist.clone();
                list.retain(|n| !names.contains(n));
                self.set_allowlist(id, list)
            }
            // Block all of the names or none.
            Websites::Block if r.blocked.len() + names.len() > crate::firewall::MAX_SITES => {
                Err(EngineError::TooMany("blocked websites"))
            }
            Websites::Block => names.iter().try_for_each(|n| self.block_site(id, n)),
            Websites::Unblock => names.iter().try_for_each(|n| self.unblock_site(id, n)),
        }
    }
}
