// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Personas: one side of the user online, each in a Space of its own.
//!
//! A persona is an ordinary Space of the kind *Social*, built on a template with only a browser and
//! with the preset *Ask first*. Its record also has a [`Persona`]: who it is, and its websites.
//! *Social* is only the group in which the app shows personas; nothing is stored for the group
//! itself.
//!
//! What matters is that two personas cannot be linked to each other. A paste between two of them
//! asks every time, which the policy decides from `Settings::persona`. A record that can't be
//! trusted keeps its kind, so this rule still holds for it. SealedOff makes no account, reads no
//! sign-in and automates nothing: a website is a name and an address, and opening one opens the
//! address in the persona's own browser.
//!
//! How it works:
//! - `create_persona` makes the Space and connects it to the internet the way its answer to *Who is
//!   this?* suggests.
//! - `clean_address` accepts only plain web addresses from the user.
//! - `between_personas` and `shares_address_with` tell where two personas could be linked.
//!
//! Where it fits:
//! - Called by the app (`crates/host/src/spaces.rs`) and by `crates/cli`.
//! - The Space itself is made by `create.rs`. Pictures sent to a persona are cleaned in
//!   `pictures.rs`.

use crate::appliances::{ApplianceKind, Internet};
use crate::error::said;
use crate::kinds::Kind;
use crate::look::Color;
use crate::{EngineError, SpaceManager, SpaceRecord};
use sealedoff_policy::Endpoint;
use serde::{Deserialize, Serialize};

/// The template that every persona is built on: a browser, and Files as in every Space.
pub const TEMPLATE: &str = "browser";

/// How many websites one persona lists at most, so that its page fits on one screen.
pub const MAX_SITES: usize = 24;

/// The answer to *Who is this?*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    /// Friends and family, under the user's own name.
    Me,
    /// Colleagues and clients, under the user's own name.
    Work,
    /// A page run for a business or for someone else.
    Brand,
    /// An interest that is kept apart from the user's own name.
    Private,
}

impl Who {
    /// Every answer.
    pub const ALL: [Who; 4] = [Who::Me, Who::Work, Who::Brand, Who::Private];

    /// Returns the name of the answer in records and in the app's strings.
    pub fn key(self) -> &'static str {
        match self {
            Who::Me => "me",
            Who::Work => "work",
            Who::Brand => "brand",
            Who::Private => "private",
        }
    }

    /// Returns the answer that [`Self::key`] names `s`, if there is one.
    pub fn parse(s: &str) -> Option<Who> {
        Who::ALL.into_iter().find(|w| w.key() == s)
    }

    /// Returns how a new persona goes online unless the user chooses otherwise: a private name goes
    /// through Tor, so that websites do not see the Mac's address, and the others go online
    /// directly.
    pub fn internet(self) -> Internet {
        match self {
            Who::Private => Internet::Through(vec![ApplianceKind::Tor]),
            _ => Internet::Normal,
        }
    }
}

/// What a persona's record has in addition to that of any Space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Persona {
    pub who: Who,
    /// Its websites, in the order the user chose: the id of a listed one ([`SITES`]), or an address
    /// the user typed, as [`clean_address`] returns it.
    #[serde(default)]
    pub sites: Vec<String>,
}

/// A well-known website, by its name in plain text and its address. No logo, icon or colour of its
/// maker is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Site {
    pub id: &'static str,
    pub name: &'static str,
    pub address: &'static str,
}

/// The well-known websites that the app offers.
pub const SITES: &[Site] = &[
    Site {
        id: "instagram",
        name: "Instagram",
        address: "https://www.instagram.com/",
    },
    Site {
        id: "tiktok",
        name: "TikTok",
        address: "https://www.tiktok.com/",
    },
    Site {
        id: "x",
        name: "X",
        address: "https://x.com/",
    },
    Site {
        id: "linkedin",
        name: "LinkedIn",
        address: "https://www.linkedin.com/",
    },
    Site {
        id: "facebook",
        name: "Facebook",
        address: "https://www.facebook.com/",
    },
    Site {
        id: "youtube",
        name: "YouTube",
        address: "https://www.youtube.com/",
    },
    Site {
        id: "reddit",
        name: "Reddit",
        address: "https://www.reddit.com/",
    },
    Site {
        id: "bluesky",
        name: "Bluesky",
        address: "https://bsky.app/",
    },
    Site {
        id: "mastodon",
        name: "Mastodon",
        address: "https://joinmastodon.org/",
    },
    Site {
        id: "threads",
        name: "Threads",
        address: "https://www.threads.com/",
    },
];

/// Returns a listed website by its id.
pub fn site(id: &str) -> Option<&'static Site> {
    SITES.iter().find(|s| s.id == id)
}

/// The longest address that is kept, in bytes.
const LONGEST_ADDRESS: usize = 200;
/// The longest part of a host name between two dots (RFC 1035).
const LONGEST_LABEL: usize = 63;
/// The longest host name (RFC 1035).
const LONGEST_HOST: usize = 253;

/// Returns an address the user typed in the form in which it is kept and opened: `https://`, a host
/// name, and a path if one was given. Returns `None` for anything else: another protocol, an IP
/// address, a port, a login in the address, or more than [`LONGEST_ADDRESS`] bytes.
pub fn clean_address(typed: &str) -> Option<String> {
    let t = typed.trim();
    if t.is_empty()
        || t.len() > LONGEST_ADDRESS
        || t.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let rest = match t.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => rest,
        Some(_) => return None,
        None => t,
    };
    let (host, path) = match rest.find(['/', '?', '#']) {
        Some(n) => rest.split_at(n),
        None => (rest, ""),
    };
    // Check the host name part by part.
    let host = host.to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |l: &&str| {
        !l.is_empty()
            && l.len() <= LONGEST_LABEL
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    // The last part must have a letter, or it is an IP address.
    let named = labels
        .last()
        .is_some_and(|l| l.bytes().any(|b| b.is_ascii_alphabetic()));
    if labels.len() < 2 || host.len() > LONGEST_HOST || !labels.iter().all(label_ok) || !named {
        return None;
    }
    // Check the path, and put the address together.
    if !path.is_ascii() || path.contains(['\\', '"', '<', '>', '`', '{', '}', '|', '^']) {
        return None;
    }
    let path = if path.is_empty() { "/" } else { path };
    let url = if path.starts_with('/') {
        format!("https://{host}{path}")
    } else {
        format!("https://{host}/{path}")
    };
    sealedoff_protocol::url_ok(&url).then_some(url)
}

/// Returns the address that an entry opens: that of a listed website, or the user's own.
pub fn address(entry: &str) -> Option<String> {
    match site(entry) {
        Some(s) => Some(s.address.to_string()),
        None => clean_address(entry).filter(|a| a == entry),
    }
}

/// Returns what an entry is called on screen: the name of a listed website, or the host of an
/// address.
pub fn site_name(entry: &str) -> String {
    match site(entry) {
        Some(s) => s.name.to_string(),
        None => entry
            .strip_prefix("https://")
            .unwrap_or(entry)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or(entry)
            .trim_start_matches("www.")
            .to_string(),
    }
}

/// Returns the entries as they are kept: ids and cleaned addresses, each once, in the order given.
/// Fails for an address that is not accepted, or for too many.
pub fn clean_sites(sites: &[String]) -> Result<Vec<String>, EngineError> {
    let mut out: Vec<String> = Vec::new();
    for s in sites {
        let entry = match site(s) {
            Some(listed) => listed.id.to_string(),
            None => clean_address(s).ok_or(EngineError::SiteAddress)?,
        };
        // The address of a listed website becomes that website's id.
        let entry = SITES
            .iter()
            .find(|l| l.address == entry)
            .map(|l| l.id.to_string())
            .unwrap_or(entry);
        if !out.contains(&entry) {
            out.push(entry);
        }
    }
    if out.len() > MAX_SITES {
        return Err(EngineError::TooMany("sites"));
    }
    Ok(out)
}

impl SpaceManager {
    /// Makes a new persona, a Space of the kind *Social*. `internet` is how it goes online; `None`
    /// takes what [`Who::internet`] suggests. A persona that is to use a VPN is made without
    /// internet until its VPN file is chosen, so that it does not go online directly by accident.
    pub fn create_persona(
        &mut self,
        name: &str,
        who: Who,
        color: Option<Color>,
        sites: &[String],
        internet: Option<Internet>,
    ) -> Result<SpaceRecord, EngineError> {
        let sites = clean_sites(sites)?;
        let internet = internet.unwrap_or_else(|| who.internet());
        internet.check()?;
        if internet == Internet::Airgapped {
            return Err(EngineError::PersonaInternet);
        }
        // Red is kept for Incognito.
        let color = color.filter(|c| *c != Color::Red);
        let made = self.create_space(crate::SpaceChoices {
            name: Some(name),
            color,
            ..crate::SpaceChoices::of(Kind::Social)
        })?;
        let r = self.spaces.get_mut(&made.id).expect("just made");
        r.persona = Some(Persona { who, sites });
        let whole = self.save().and_then(|()| match internet {
            Internet::Normal => Ok(()),
            other => self.set_internet(&made.id, other).map(|_| ()),
        });
        // A persona that could not be connected as asked is deleted again.
        if let Err(e) = whole {
            said(
                "a persona made in part was not taken away",
                self.delete(&made.id),
            );
            return Err(e);
        }
        self.note_of_space("feed.persona.made", &made.id);
        Ok(self.spaces[&made.id].clone())
    }

    /// Returns every persona, sorted by name.
    pub fn personas(&self) -> Vec<&SpaceRecord> {
        let mut all: Vec<&SpaceRecord> = self.spaces().filter(|r| r.is_persona()).collect();
        all.sort_by_key(|r| r.name.to_lowercase());
        all
    }

    /// Returns the record of persona `id`. Fails for any other Space.
    fn persona(&self, id: &str) -> Result<&SpaceRecord, EngineError> {
        let r = self
            .space(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        if r.is_persona() {
            Ok(r)
        } else {
            Err(EngineError::NotAPersona(r.name.clone()))
        }
    }

    /// Returns who a persona is, and its websites. If the record has lost this, because it was
    /// damaged or not trusted, the persona counts as a private name without websites.
    pub fn persona_part(&self, id: &str) -> Result<Persona, EngineError> {
        Ok(self.persona(id)?.persona.clone().unwrap_or(Persona {
            who: Who::Private,
            sites: Vec::new(),
        }))
    }

    /// Sets a persona's websites: the whole list, in order. Returns the list as it is kept.
    pub fn set_persona_sites(
        &mut self,
        id: &str,
        sites: &[String],
    ) -> Result<Vec<String>, EngineError> {
        let mut part = self.persona_part(id)?;
        part.sites = clean_sites(sites)?;
        let kept = part.sites.clone();
        let r = self.spaces.get_mut(id).expect("checked above");
        let before = r.clone();
        r.persona = Some(part);
        self.save_change(id, before)?;
        Ok(kept)
    }

    /// Returns the address that an entry of a persona opens. Fails for an entry that is not in the
    /// persona's own record, so that only what the user listed is opened.
    pub fn persona_site(&self, id: &str, entry: &str) -> Result<String, EngineError> {
        let part = self.persona_part(id)?;
        part.sites
            .iter()
            .find(|s| s.as_str() == entry)
            .and_then(|s| address(s))
            .ok_or(EngineError::SiteAddress)
    }

    /// Notes in the feed what became of pictures sent to a persona: how many arrived without the
    /// place and time at which they were taken, and how many were sent unchanged because the switch
    /// was off. Their names are not recorded.
    pub fn record_pictures(
        &self,
        from: &Endpoint,
        to: &Endpoint,
        cleaned: u32,
        kept: u32,
    ) -> Result<(), EngineError> {
        if cleaned > 0 {
            self.note(
                "feed.pictures.cleaned",
                from.clone(),
                to.clone(),
                Some(cleaned),
                None,
            )?;
        }
        if kept > 0 {
            self.note(
                "feed.pictures.kept",
                from.clone(),
                to.clone(),
                Some(kept),
                None,
            )?;
        }
        Ok(())
    }

    /// Returns whether both sides are personas. What crosses between two personas could link them.
    pub fn between_personas(&self, a: &Endpoint, b: &Endpoint) -> bool {
        let is = |e: &Endpoint| match e {
            Endpoint::Space(id) => self.space(id).is_some_and(|r| r.is_persona()),
            Endpoint::Mac => false,
        };
        a != b && is(a) && is(b)
    }

    /// Returns the other personas whose websites see the same internet address as this one's: those
    /// that, like it, go online directly with the Mac's address. A persona behind Tor or a VPN, or
    /// without internet, shares none.
    pub fn shares_address_with(&self, id: &str) -> Vec<String> {
        let Ok(me) = self.persona(id) else {
            return Vec::new();
        };
        if !me.internet.own_address() {
            return Vec::new();
        }
        self.personas()
            .into_iter()
            .filter(|r| r.id != id && r.internet.own_address())
            .map(|r| r.name.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_https_and_a_name_or_it_is_refused() {
        // Accepted, in the form in which it is kept.
        for (typed, kept) in [
            ("example.com", "https://example.com/"),
            ("  Example.COM  ", "https://example.com/"),
            ("https://example.com", "https://example.com/"),
            (
                "HTTPS://news.example.com/@me",
                "https://news.example.com/@me",
            ),
            ("example.com/a?b=c#d", "https://example.com/a?b=c#d"),
            ("example.com?x=1", "https://example.com/?x=1"),
        ] {
            assert_eq!(clean_address(typed).as_deref(), Some(kept), "{typed}");
        }
        // Refused: other protocols, logins, ports, bare IP addresses, and names or paths that are not
        // well formed.
        for typed in [
            "",
            "localhost",
            "http://example.com",
            "ftp://example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://user:pw@example.com/",
            "example.com:8443",
            "10.0.0.1",
            "https://192.168.1.1/",
            "exa mple.com",
            "example.com/a b",
            "-bad.example.com",
            "bad-.example.com",
            "exa_mple.com",
            "example..com",
            "example.com/\u{202e}evil",
            "example.com/<script>",
        ] {
            assert_eq!(clean_address(typed), None, "{typed:?}");
        }
        assert_eq!(clean_address(&format!("{}.com", "a".repeat(200))), None);
    }

    #[test]
    fn every_listed_site_has_one_id_a_name_and_an_address_that_opens() {
        let mut ids = std::collections::BTreeSet::new();
        for s in SITES {
            assert!(ids.insert(s.id), "{} twice", s.id);
            assert!(!s.name.is_empty());
            assert_eq!(clean_address(s.address).as_deref(), Some(s.address));
            assert_eq!(address(s.id).as_deref(), Some(s.address));
            assert_eq!(site_name(s.id), s.name);
            // An id cannot be mistaken for an address, nor an address for an id.
            assert!(clean_address(s.id).is_none());
        }
        assert_eq!(
            site_name("https://www.example.social/@me"),
            "example.social"
        );
        assert_eq!(address("example.com"), None, "only as it is kept");
        assert_eq!(
            address("https://example.com/").as_deref(),
            Some("https://example.com/")
        );
    }

    #[test]
    fn sites_are_kept_once_each_in_order_and_a_bad_one_refuses_all() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            clean_sites(&s(&[
                "linkedin",
                "example.com",
                "https://www.instagram.com/",
                "linkedin",
                "https://example.com/"
            ]))
            .unwrap(),
            s(&["linkedin", "https://example.com/", "instagram"])
        );
        assert!(clean_sites(&s(&["linkedin", "not a site"])).is_err());
        let many: Vec<String> = (0..=MAX_SITES)
            .map(|n| format!("s{n}.example.com"))
            .collect();
        assert!(clean_sites(&many).is_err());
    }

    #[test]
    fn who_has_a_key_and_only_a_private_name_starts_behind_tor() {
        for w in Who::ALL {
            assert_eq!(Who::parse(w.key()), Some(w));
            assert_eq!(w.internet() == Internet::Normal, w != Who::Private, "{w:?}");
        }
        assert_eq!(Who::parse("anonymous"), None);
    }
}
