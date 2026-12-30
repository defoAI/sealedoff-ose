// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tells the apps in a Space which language, region and time zone the user has, or hides them.
//!
//! One rule decides it, [`speaks`]. A Space gets SealedOff's own language with this computer's
//! region and time zone, or the language chosen for it. A Space that hides who the user is (it goes
//! through Tor, or is a throwaway) starts in English with UTC, whatever this computer is set to,
//! because a rare language or a time zone gives the user away. If the user chose a language for
//! such a Space, it is told that language and nothing else.
//!
//! How it works:
//! 1. The rule is applied when a Space starts, and `language_message` tells the agent. A change,
//!    such as sending the Space through Tor, takes effect at the next start.
//! 2. The translations of apps are packages in the Space's template. SealedOff's own language is
//!    part of every ordinary build. A language chosen for one Space is fetched by a job of its own
//!    ([`crate::jobs::Task::Language`]).
//!
//! Where it fits:
//! - The app sets the computer's own language with `set_own_language`, and shows `language_view` on
//!   a Space's page.
//! - The languages SealedOff knows are in `crates/protocol`.

use crate::templates::is_appliance_template;
use crate::{EngineError, SpaceManager, SpaceRecord};
use sealedoff_protocol::languages::{language, zone_ok, PLAIN};
use sealedoff_protocol::HostMsg;
use serde::Serialize;

/// SealedOff's own language, and this computer's region and time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    pub tag: String,
    /// Two letters, or empty when this computer names none.
    pub region: String,
    pub zone: String,
}

impl Default for Own {
    fn default() -> Self {
        Own {
            tag: PLAIN.into(),
            region: String::new(),
            zone: "UTC".into(),
        }
    }
}

/// What the apps of a Space are told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Speaks {
    pub tag: &'static str,
    /// The locale for the C library, without the encoding, such as `de_AT`, or `de` when no region
    /// is told.
    pub locale: String,
    pub zone: String,
}

/// Applies the rule. `chosen` is the language set for the Space, and `hides` says that the Space
/// hides who the user is.
pub fn speaks(chosen: Option<&str>, hides: bool, own: &Own) -> Speaks {
    let plain = || language(PLAIN).expect("on the list");
    let chosen = chosen.and_then(language);
    if hides {
        let l = chosen.unwrap_or_else(plain);
        return Speaks {
            tag: l.tag,
            locale: l.locale(None),
            zone: "UTC".into(),
        };
    }
    let l = chosen.or_else(|| language(&own.tag)).unwrap_or_else(plain);
    Speaks {
        tag: l.tag,
        locale: l.locale(Some(&own.region)),
        zone: own.zone.clone(),
    }
}

impl SpaceRecord {
    /// Returns whether this Space hides who the user is: it goes through Tor, or is a throwaway. A
    /// VPN alone does not count, because it only changes the address and is often used for work.
    pub fn hides(&self) -> bool {
        self.throwaway
            || self
                .internet
                .appliances()
                .contains(&crate::appliances::ApplianceKind::Tor)
    }
}

/// The language of a Space, for its page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LanguageView {
    /// The language the user chose. `None` for the same as SealedOff, or English where `hides` is
    /// set.
    pub chosen: Option<String>,
    pub tag: &'static str,
    pub locale: String,
    pub zone: String,
    pub hides: bool,
    /// Whether the translations of its apps are in its template.
    pub ready: bool,
    /// Whether it runs with other values now and gets these at its next start.
    pub waits: bool,
}

impl SpaceManager {
    /// Sets SealedOff's own language and this computer's region and time zone. The app calls this
    /// when it starts.
    pub fn set_own_language(&mut self, tag: &str, region: &str, zone: Option<&str>) {
        self.own_language = Own {
            tag: tag.into(),
            region: region.into(),
            zone: zone.filter(|z| zone_ok(z)).unwrap_or("UTC").into(),
        };
    }

    /// Returns what the apps of the Space `r` are to be told.
    pub(crate) fn speaks(&self, r: &SpaceRecord) -> Speaks {
        speaks(r.language.as_deref(), r.hides(), &self.own_language)
    }

    /// Returns what the page of Space `id` shows about its language. `None` for a Mac Space, which
    /// has a language setting of its own.
    pub fn language_view(&self, id: &str) -> Option<LanguageView> {
        let r = self.space(id).filter(|r| !r.is_mac())?;
        let s = self.speaks(r);
        Some(LanguageView {
            // A language this version doesn't know, from the record of a newer one, counts as not
            // chosen.
            chosen: r.language.clone().filter(|t| language(t).is_some()),
            ready: self.language_ready(id),
            waits: self.language_waits(id),
            tag: s.tag,
            locale: s.locale,
            zone: s.zone,
            hides: r.hides(),
        })
    }

    /// Sets the language of Space `id`, or SealedOff's own with `None`. It takes effect at the next
    /// start.
    pub fn set_language(&mut self, id: &str, tag: Option<&str>) -> Result<(), EngineError> {
        self.linux_space(id)?;
        if tag.is_some_and(|t| language(t).is_none()) {
            return Err(EngineError::UnknownLanguage);
        }
        let r = self.spaces.get_mut(id).expect("recorded");
        if r.language.as_deref() == tag {
            return Ok(());
        }
        let before = r.clone();
        r.language = tag.map(Into::into);
        self.save_change(id, before)?;
        let key = match tag {
            Some(_) => "feed.language.chosen",
            None => "feed.language.same",
        };
        self.note_of_space(key, id);
        Ok(())
    }

    /// Returns whether Space `id` runs with another language, region or time zone than it will get
    /// at its next start.
    pub(crate) fn language_waits(&self, id: &str) -> bool {
        let now = self.running.get(id).and_then(|x| x.speaks.as_ref());
        match (self.space(id), now) {
            (Some(r), Some((now, _))) => *now != self.speaks(r),
            _ => false,
        }
    }

    /// Returns whether the translations that Space `id` needs are in its template. A template
    /// without apps has nothing to translate.
    pub fn language_ready(&self, id: &str) -> bool {
        let Some(r) = self.space(id) else {
            return true;
        };
        let tag = self.speaks(r).tag;
        let Some(t) = r.template.as_deref().and_then(|t| self.template(t).ok()) else {
            return true;
        };
        tag == PLAIN
            || t.recipe.is_empty() && t.kits.is_empty()
            || t.current
                .languages
                .as_ref()
                .is_some_and(|l| l.iter().any(|x| x == tag))
    }

    /// Returns the languages into which the next version of `template` is translated: SealedOff's
    /// own, and those of the Spaces on it. English is left out because it needs no translation. An
    /// appliance has none.
    pub(crate) fn languages_for(&self, template: &str) -> Vec<String> {
        if is_appliance_template(template) {
            return Vec::new();
        }
        let own = speaks(None, false, &self.own_language).tag;
        let mut all: Vec<String> = self
            .spaces
            .values()
            .filter(|r| r.template.as_deref() == Some(template))
            .map(|r| self.speaks(r).tag)
            .chain([own])
            .filter(|t| *t != PLAIN)
            .map(Into::into)
            .collect();
        all.sort();
        all.dedup();
        all
    }

    /// Returns the message that tells the agent of running Space `id` its language, before the
    /// first app starts. `None` if the agent is too old to understand it, because the template has
    /// not been built on this app's image yet.
    pub fn language_message(&self, id: &str) -> Option<HostMsg> {
        let (s, understood) = self.running.get(id)?.speaks.as_ref()?;
        understood.then(|| HostMsg::Language {
            tag: s.tag.into(),
            locale: s.locale.clone(),
            zone: s.zone.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appliances::{ApplianceKind, Internet};
    use crate::kinds::Kind;
    use crate::templates::Change;
    use crate::testkit::{app, built, manager};

    fn vienna(tag: &str) -> Own {
        Own {
            tag: tag.into(),
            region: "AT".into(),
            zone: "Europe/Vienna".into(),
        }
    }

    fn told(s: &Speaks) -> (&str, &str, &str) {
        (s.tag, &s.locale, &s.zone)
    }

    #[test]
    fn a_space_speaks_sealedoffs_language_or_its_own_choice() {
        let s = speaks(None, false, &vienna("de"));
        assert_eq!(told(&s), ("de", "de_AT", "Europe/Vienna"));
        let s = speaks(Some("ja"), false, &vienna("de"));
        assert_eq!(told(&s), ("ja", "ja_AT", "Europe/Vienna"));
        // An unknown language, whether SealedOff's or the Space's, becomes English.
        let s = speaks(Some("tlh"), false, &vienna("qps"));
        assert_eq!(told(&s), ("en-US", "en_AT", "Europe/Vienna"));
    }

    #[test]
    fn a_space_that_hides_who_its_owner_is_tells_only_what_was_chosen() {
        for own in ["de", "ar", "en-GB", "zh-Hans"] {
            let s = speaks(None, true, &vienna(own));
            assert_eq!(told(&s), ("en-US", "en_US", "UTC"), "{own}");
        }
        let s = speaks(Some("de"), true, &vienna("de"));
        assert_eq!(told(&s), ("de", "de", "UTC"), "no region, no time zone");
        let s = speaks(Some("pt-BR"), true, &vienna("de"));
        assert_eq!(told(&s), ("pt-BR", "pt_BR", "UTC"));
    }

    #[test]
    fn a_language_is_kept_and_an_old_record_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.set_own_language("de", "AT", Some("Europe/Vienna"));
        let id = m.create(Kind::Work, None).unwrap().id;
        let text = crate::testkit::text_of(dir.path(), "spaces.json");
        assert!(
            !text.contains("\"language\""),
            "nothing set, nothing written"
        );
        m.set_language(&id, Some("ja")).unwrap();
        assert!(m.set_language(&id, Some("tlh")).is_err());
        assert!(m.set_language("nobody", None).is_err());
        drop(m);
        let mut m = manager(dir.path());
        assert!(m.space(&id).is_some());
        // Until the app says otherwise, the computer has no region and no time zone.
        let v = m.language_view(&id).unwrap();
        assert_eq!((v.chosen.as_deref(), v.tag), (Some("ja"), "ja"));
        assert_eq!((v.locale.as_str(), v.zone.as_str()), ("ja_JP", "UTC"));
        m.set_language(&id, None).unwrap();
        m.set_own_language("de", "AT", Some("../../etc/passwd"));
        let v = m.language_view(&id).unwrap();
        assert_eq!((v.chosen, v.tag, v.zone.as_str()), (None, "de", "UTC"));
        let r = m.spaces.get_mut(&id).unwrap();
        r.language = Some("ja".into());
        r.make_safest();
        assert_eq!(r.language, None);
    }

    /// A Space that is switched to Tor while it runs follows the rule from its next start. Until
    /// then its agent is told what it started with.
    #[test]
    fn a_space_sent_through_tor_becomes_english_at_its_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.set_own_language("de", "AT", Some("Europe/Vienna"));
        let id = m.create(Kind::Work, None).unwrap().id;
        m.start(&id).unwrap();
        let german = HostMsg::Language {
            tag: "de".into(),
            locale: "de_AT".into(),
            zone: "Europe/Vienna".into(),
        };
        assert_eq!(m.language_message(&id), Some(german.clone()));
        assert!(!m.language_waits(&id));
        m.set_internet(&id, Internet::Through(vec![ApplianceKind::Tor]))
            .unwrap();
        assert_eq!(m.language_message(&id), Some(german));
        assert!(m.at_next_start(&id).1.contains(&crate::NextStart::Language));
        assert!(m.language_view(&id).unwrap().hides);
        m.lock(&id).unwrap();
        m.start(&id).unwrap();
        assert_eq!(
            m.language_message(&id),
            Some(HostMsg::Language {
                tag: "en-US".into(),
                locale: "en_US".into(),
                zone: "UTC".into(),
            })
        );
        assert!(!m.at_next_start(&id).1.contains(&crate::NextStart::Language));
    }

    #[test]
    fn a_throwaway_is_english_unless_incognito_was_given_a_language() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.set_own_language("de", "AT", Some("Europe/Vienna"));
        let incognito = m.create(Kind::Incognito, None).unwrap().id;
        let work = m.create(Kind::Work, None).unwrap().id;
        let opened = |m: &mut SpaceManager, from: Option<&str>| {
            let t = m.new_throwaway_for(from).unwrap();
            let v = m.language_view(&t.id).unwrap();
            assert!(v.hides && v.zone == "UTC");
            m.forget(&t.id, crate::throwaways::Ended::Forgotten)
                .unwrap();
            v.locale
        };
        // Incognito itself goes online with this computer's address and language, but its
        // throwaways hide the language.
        assert_eq!(m.language_view(&incognito).unwrap().tag, "de");
        assert_eq!(opened(&mut m, None), "en_US");
        m.set_language(&incognito, Some("fr")).unwrap();
        assert_eq!(opened(&mut m, None), "fr");
        assert_eq!(opened(&mut m, Some(&work)), "fr");
        // A link opened from a Space behind Tor opens in a throwaway that hides the language too.
        m.set_internet(&work, Internet::Through(vec![ApplianceKind::Tor]))
            .unwrap();
        assert_eq!(opened(&mut m, Some(&work)), "en_US");
    }

    #[test]
    fn a_template_is_translated_for_the_spaces_on_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        assert!(
            m.languages_for("everyday").is_empty(),
            "English needs nothing"
        );
        m.set_own_language("de", "AT", None);
        let work = m.create_on(Kind::Work, None, "everyday").unwrap().id;
        let home = m.create_on(Kind::Personal, None, "everyday").unwrap().id;
        assert_eq!(m.languages_for("everyday"), ["de"]);
        assert!(m.languages_for("tor-gateway").is_empty());
        let b = built(
            &m,
            "everyday",
            1,
            &["firefox"],
            vec![app("firefox", "firefox")],
            Change::Build,
        );
        m.commit_build(b).unwrap();
        assert!(m.language_ready(&work));
        m.set_language(&home, Some("ja")).unwrap();
        assert_eq!(m.languages_for("everyday"), ["de", "ja"]);
        assert!(m.language_ready(&work) && !m.language_ready(&home));
        m.set_language(&home, Some("en-US")).unwrap();
        assert!(m.language_ready(&home));
        assert_eq!(m.languages_for("browser"), ["de"]);
    }
}
