// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Describes how a Space's windows look on the Mac: the colour, the symbol and the tag with its
//! name.
//!
//! The frame is how the user knows which Space a window belongs to, so a Space must not be able to
//! fake it. Everything in it comes from the engine's record, and the Mac draws it outside the area
//! the Space draws in.
//!
//! How it works:
//! 1. [`Frame::of`] takes the name, colour and symbol from a Space's record.
//! 2. [`Frame::with_net`] adds how the Space reaches the internet now, such as through Tor.
//! 3. [`Frame::tag`] puts the tag's text together, and [`Frame::look`] gives the window host the
//!    rest.
//!
//! Where it fits:
//! - `opening.rs` makes a Space's first frame, and `Desktop::restyle` replaces it when something
//!   changed.
//! - `events.rs` passes the frame to the window host with each new window; `opening.rs` does so for
//!   a Mac Space.

use sealedoff_engine::look::{Color, Symbol};
use sealedoff_platform_macos::apps as windowhost;
use sealedoff_words::Words as Strings;

/// Returns the name of the SF Symbol (Apple's set of icons) that the Mac draws for a Space's
/// symbol. The app's screen draws the same symbols with line icons of its own.
pub fn sf_symbol(s: Symbol) -> &'static str {
    match s {
        Symbol::Briefcase => "briefcase",
        Symbol::House => "house",
        Symbol::Bank => "building.columns",
        Symbol::Code => "chevron.left.forwardslash.chevron.right",
        Symbol::Flask => "flask",
        Symbol::Spark => "sparkles",
        Symbol::Heart => "heart",
        Symbol::School => "graduationcap",
        Symbol::Cart => "cart",
        Symbol::People => "person.2",
        Symbol::Travel => "paperplane",
        Symbol::Globe => "globe",
        Symbol::Laptop => "laptopcomputer",
        Symbol::Games => "gamecontroller",
        Symbol::Leaf => "leaf",
        Symbol::Book => "book",
        Symbol::Camera => "camera",
        Symbol::Key => "key",
    }
}

/// How the windows of one Space look on the Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub name: String,
    pub color: Color,
    pub symbol: Symbol,
    /// The Space forgets when it closes. Its frame is dashed and the tag says so (SP-11).
    pub forgets: bool,
    /// How the Space reaches the internet, when that is not simply through the Mac: the last part
    /// of a `tag.net.*` key in words/en.js (through Tor and checked, still checking, no internet,
    /// airgapped and so on).
    pub net: Option<&'static str>,
    /// The Space has a password of its own, which the tag shows beside the name.
    pub own: bool,
    /// The Space is a persona. Its tag reads "{name} · Social" and its symbol is a round badge with
    /// its initial, so that two personas of one colour can still be told apart.
    pub persona: bool,
    /// What the Space sends and gets is being captured now. The tag says so, in every window.
    pub captured: bool,
}

/// Returns the SF Symbol of a persona: a round badge with the first letter or digit of its name, or
/// a person in a circle when the name starts with anything else.
pub fn persona_symbol(name: &str) -> &'static str {
    const BADGES: [&str; 36] = [
        "a.circle.fill",
        "b.circle.fill",
        "c.circle.fill",
        "d.circle.fill",
        "e.circle.fill",
        "f.circle.fill",
        "g.circle.fill",
        "h.circle.fill",
        "i.circle.fill",
        "j.circle.fill",
        "k.circle.fill",
        "l.circle.fill",
        "m.circle.fill",
        "n.circle.fill",
        "o.circle.fill",
        "p.circle.fill",
        "q.circle.fill",
        "r.circle.fill",
        "s.circle.fill",
        "t.circle.fill",
        "u.circle.fill",
        "v.circle.fill",
        "w.circle.fill",
        "x.circle.fill",
        "y.circle.fill",
        "z.circle.fill",
        "0.circle.fill",
        "1.circle.fill",
        "2.circle.fill",
        "3.circle.fill",
        "4.circle.fill",
        "5.circle.fill",
        "6.circle.fill",
        "7.circle.fill",
        "8.circle.fill",
        "9.circle.fill",
    ];
    match name.trim().chars().next().map(|c| c.to_ascii_lowercase()) {
        Some(c @ 'a'..='z') => BADGES[c as usize - 'a' as usize],
        Some(c @ '0'..='9') => BADGES[26 + c as usize - '0' as usize],
        _ => "person.crop.circle.fill",
    }
}

impl Frame {
    /// Returns the SF Symbol on the Space's windows: a persona's badge, or the Space's own symbol.
    pub fn mark(&self) -> &'static str {
        if self.persona {
            persona_symbol(&self.name)
        } else {
            sf_symbol(self.symbol)
        }
    }

    /// Makes the frame for the Space with record `r`. How it reaches the internet is not in the
    /// record; [`Self::with_net`] adds it.
    pub fn of(r: &sealedoff_engine::SpaceRecord) -> Frame {
        Frame {
            name: r.name.clone(),
            color: r.color,
            symbol: r.symbol.unwrap_or(r.kind.defaults().symbol),
            forgets: r.disposable,
            net: None,
            own: r.own.is_some(),
            persona: r.is_persona(),
            captured: false,
        }
    }

    /// Returns the frame with how the Space reaches the internet now. `st` comes from the engine
    /// and not from the Space, so a Space cannot pretend to be behind Tor.
    pub fn with_net(mut self, st: &sealedoff_engine::appliances::NetStatus) -> Frame {
        use sealedoff_engine::appliances::{ApplianceKind, NetState};
        let tor = st.appliances.iter().any(|a| a.kind == ApplianceKind::Tor);
        let vpn = st.appliances.iter().any(|a| a.kind == ApplianceKind::Vpn);
        let pihole = st
            .appliances
            .iter()
            .any(|a| a.kind == ApplianceKind::PiHole);
        self.net = match (st.state, tor, vpn) {
            (NetState::Normal, ..) => None,
            (NetState::Off, ..) => Some("off"),
            // An airgapped Space never has a network, and every window says so.
            (NetState::Airgapped, ..) => Some("airgapped"),
            (NetState::On, true, true) => Some("torVpn"),
            (NetState::On, true, false) => Some("tor"),
            (NetState::On, false, true) => Some("vpn"),
            (NetState::Preparing | NetState::Checking, true, _) => Some("checking"),
            (NetState::Preparing | NetState::Checking, false, true) => Some("vpnChecking"),
            (NetState::Waiting, true, _) => Some("waiting"),
            (NetState::Waiting, false, true) => Some("vpnWaiting"),
            (NetState::Failed, true, _) => Some("failed"),
            (NetState::Failed, false, true) => Some("vpnFailed"),
            // A Pi-hole alone does not hide where the user is. So the tag mentions it only until it
            // is checked, or when it failed.
            (state, false, false) if pihole => match state {
                NetState::On => None,
                NetState::Preparing | NetState::Checking => Some("piholeChecking"),
                _ => Some("piholeFailed"),
            },
            // The same holds for its firewall, which is a process on the Mac if there is no appliance.
            (state, false, false)
                if st
                    .appliances
                    .iter()
                    .all(|a| a.kind == ApplianceKind::Firewall) =>
            {
                match state {
                    NetState::On => None,
                    NetState::Preparing | NetState::Checking => Some("firewallChecking"),
                    _ => Some("firewallFailed"),
                }
            }
            _ => Some("chain"),
        };
        self
    }

    /// Returns the frame with whether what the Space sends and gets is being captured now.
    pub fn with_capture(mut self, on: bool) -> Frame {
        self.captured = on;
        self
    }

    /// Returns the colours and the symbol that the window host draws the frame with.
    pub fn look(&self) -> windowhost::Look<'static> {
        windowhost::Look {
            light: self.color.light(),
            dark: self.color.dark(),
            symbol: self.mark(),
            forgets: self.forgets,
        }
    }

    /// Returns the look of a Mac Space's one window: the tag, colours and symbol of the frame, and
    /// a line that says that nothing can be copied or sent in or out yet.
    ///
    /// `front` brings the window to the front, for a Space that the user has just opened.
    pub fn mac_look(&self, strings: &Strings, front: bool) -> sealedoff_hypervisor::WindowLook {
        sealedoff_hypervisor::WindowLook {
            name: self.tag(strings),
            symbol: self.mark().into(),
            light: self.color.light(),
            dark: self.color.dark(),
            forgets: self.forgets,
            note: strings.t("mac.window.note", &[]),
            front,
        }
    }

    /// Returns the text of the tag: the Space's name, whether it forgets or has a password of its
    /// own, and how it reaches the internet when that is not simply through the Mac.
    pub fn tag(&self, strings: &Strings) -> String {
        let name = if self.persona {
            strings.t("tag.persona", &[("name", &self.name)])
        } else {
            self.name.clone()
        };
        let tag = if self.forgets {
            strings.t("tag.forgets", &[("name", &name)])
        } else if self.own {
            strings.t("tag.own", &[("name", &name)])
        } else {
            name
        };
        let tag = match self.net {
            Some(k) => strings.t(&format!("tag.net.{k}"), &[("tag", &tag)]),
            None => tag,
        };
        match self.captured {
            true => strings.t("tag.captured", &[("tag", &tag)]),
            false => tag,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_engine::appliances::{NetState, NetStatus};

    /// A persona's windows say which persona they belong to without relying on colour.
    #[test]
    fn a_persona_s_windows_carry_its_initial_and_say_social() {
        let strings = Strings::load();
        let frame = |name: &str, persona| Frame {
            name: name.into(),
            color: sealedoff_engine::look::Color::Magenta,
            symbol: Symbol::People,
            forgets: false,
            net: None,
            own: false,
            persona,
            captured: false,
        };
        let social = strings.t("tag.persona", &[("name", "Night Owl")]);
        assert_ne!(social, "Night Owl");
        assert_eq!(frame("Night Owl", true).tag(&strings), social);
        assert_eq!(frame("Night Owl", true).mark(), "n.circle.fill");
        assert_eq!(frame("Night Owl", true).look().symbol, "n.circle.fill");
        assert_eq!(frame("7 West", true).mark(), "7.circle.fill");
        assert_eq!(frame(" émile", true).mark(), "person.crop.circle.fill");
        assert_eq!(frame("", true).mark(), "person.crop.circle.fill");
        assert_eq!(frame("Work", false).tag(&strings), "Work");
        // A capture is said beside everything else, and by nothing that comes from the Space.
        let plain = frame("Work", false);
        let captured = strings.t("tag.captured", &[("tag", "Work")]);
        assert_ne!(captured, "Work");
        assert_eq!(plain.clone().with_capture(true).tag(&strings), captured);
        assert_eq!(plain.with_capture(false).tag(&strings), "Work");
        assert_eq!(frame("Work", false).mark(), sf_symbol(Symbol::People));
        let mut tor = frame("Night Owl", true);
        tor.net = Some("tor");
        assert_eq!(
            tor.tag(&strings),
            strings.t("tag.net.tor", &[("tag", &social)])
        );
    }

    #[test]
    fn every_way_out_has_its_own_words_on_the_frame() {
        // An airgapped Space never reads as "through its appliances".
        let net = |st| {
            Frame {
                name: "Vault".into(),
                color: sealedoff_engine::look::Color::Green,
                symbol: Symbol::Key,
                forgets: false,
                net: None,
                own: false,
                persona: false,
                captured: false,
            }
            .with_net(&NetStatus::plain(st))
            .net
        };
        assert_eq!(net(NetState::Airgapped), Some("airgapped"));
        assert_eq!(net(NetState::Off), Some("off"));
        assert_eq!(net(NetState::Normal), None);
        let strings = Strings::load();
        for k in [
            "airgapped",
            "off",
            "tor",
            "vpn",
            "chain",
            "piholeChecking",
            "piholeFailed",
            "firewallChecking",
            "firewallFailed",
        ] {
            assert!(strings.has(&format!("tag.net.{k}")), "{k}");
        }
        // A Space with its own password shows that on every window.
        assert!(strings.has("tag.own"));
    }
}
