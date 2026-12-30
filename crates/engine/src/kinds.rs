// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The kinds of Space, and what a new Space of each kind starts with (SP-1).
//!
//! When the user makes a Space, they answer one question: what is it for? The answer, a [`Kind`],
//! sets its name, colour, symbol, settings and way to the internet. Everything can be changed
//! afterwards except whether the Space is airgapped.
//!
//! Where it fits:
//! - `create.rs` fills in a new record from [`Kind::defaults`], and `macs.rs` does so for a Mac
//!   Space.
//! - The template of each kind is chosen by `SpaceManager::default_template`. What the settings'
//!   presets mean is in `crates/policy`; colours and symbols are in `look.rs`.

use crate::look::{Color, Symbol};
use sealedoff_policy::Level;
use serde::{Deserialize, Serialize};

/// What a Space is for. The names are written into records, so renaming one would make old records
/// unreadable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Money,
    Work,
    Personal,
    Coding,
    /// Strange links and files, which are opened and then forgotten. Old records call it "Risky".
    #[serde(alias = "Risky")]
    Incognito,
    Other,
    /// Passwords and keys. Such a Space is airgapped. The first run makes one.
    Vault,
    /// A whole Mac in a Space: macOS on a disk of its own, without a template.
    Mac,
    /// A persona: one side of the user online. *Social* is the name of the group in which the app
    /// shows these Spaces.
    Social,
}

/// How many processors a new Mac Space gets. For other Spaces, `size.rs` works that out.
pub const MAC_CPUS: u32 = 4;
/// How much memory a new Mac Space gets, in MB. The user can change both under Advanced while the
/// Space is stopped.
pub const MAC_MEMORY_MB: u64 = 8192;

/// What a kind sets in a new Space. The apps come from the template instead.
pub struct Defaults {
    pub name: &'static str,
    /// The preset that gives the settings.
    pub level: Level,
    pub color: Color,
    pub symbol: Symbol,
    /// Whether the Space forgets everything when it stops.
    pub disposable: bool,
    /// How a new Space of this kind reaches the internet.
    pub internet: crate::appliances::Internet,
}

impl Kind {
    /// Every kind.
    pub const ALL: [Kind; 9] = [
        Kind::Money,
        Kind::Work,
        Kind::Personal,
        Kind::Coding,
        Kind::Incognito,
        Kind::Other,
        Kind::Vault,
        Kind::Mac,
        Kind::Social,
    ];

    /// Returns what a new Space of this kind starts with.
    pub fn defaults(self) -> Defaults {
        let t = |name, level, (color, symbol), disposable| Defaults {
            name,
            level,
            color,
            symbol,
            disposable,
            internet: crate::appliances::Internet::Normal,
        };
        match self {
            Kind::Money => t(
                "Money",
                Level::LockedDown,
                (Color::Magenta, Symbol::Bank),
                false,
            ),
            Kind::Work => t(
                "Work",
                Level::AskFirst,
                (Color::Blue, Symbol::Briefcase),
                false,
            ),
            Kind::Personal => t(
                "Personal",
                Level::AskFirst,
                (Color::Teal, Symbol::House),
                false,
            ),
            Kind::Coding => t("Code", Level::AskFirst, (Color::Amber, Symbol::Code), false),
            Kind::Incognito => t(
                "Incognito",
                Level::LockedDown,
                (Color::Red, Symbol::Flask),
                true,
            ),
            Kind::Other => t(
                "Space",
                Level::AskFirst,
                (Color::Graphite, Symbol::Spark),
                false,
            ),
            // If macOS asks for more processors or memory than a new Mac Space gets, that is raised
            // when macOS is installed.
            Kind::Mac => t(
                "Mac",
                Level::Everyday,
                (Color::Graphite, Symbol::Laptop),
                false,
            ),
            // A persona has a browser and Files, and anything that leaves it asks first.
            Kind::Social => t(
                "Persona",
                Level::AskFirst,
                (Color::Magenta, Symbol::People),
                false,
            ),
            Kind::Vault => Defaults {
                internet: crate::appliances::Internet::Airgapped,
                ..t(
                    "Vault",
                    Level::NoInternet,
                    (Color::Green, Symbol::Key),
                    false,
                )
            },
        }
    }

    /// Returns the name of a new Space of this kind when the user gives none, in SealedOff's
    /// language. [`Defaults::name`] is the English name, from which the id is made.
    pub fn its_name(self) -> String {
        let key = match self {
            Kind::Money => "name.money",
            Kind::Work => "name.work",
            Kind::Personal => "name.personal",
            Kind::Coding => "name.code",
            Kind::Incognito => "name.incognito",
            Kind::Other => "name.other",
            Kind::Mac => "name.mac",
            Kind::Social => "name.persona",
            Kind::Vault => "name.vault",
        };
        sealedoff_words::Words::load().t(key, &[])
    }

    /// Returns the kind that `s` names, in capitals or not, as the developer's command line writes
    /// it.
    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s.to_ascii_lowercase().as_str() {
            "money" => Kind::Money,
            "work" => Kind::Work,
            "personal" => Kind::Personal,
            "coding" => Kind::Coding,
            "incognito" => Kind::Incognito,
            "other" => Kind::Other,
            "vault" => Kind::Vault,
            "mac" => Kind::Mac,
            "social" => Kind::Social,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_is_called_by_its_name_in_a_record() {
        for k in Kind::ALL {
            let name = serde_json::to_value(k).unwrap();
            assert_eq!(Kind::parse(name.as_str().unwrap()), Some(k));
        }
        assert_eq!(Kind::parse("no such kind"), None);
    }
}
