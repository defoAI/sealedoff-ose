// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines the templates SealedOff brings, and what a new Space takes from one.
//!
//! A stock template is only a recipe inside the signed app. It is built on the Mac the first time a
//! Space needs it. Appliances (Tor, VPN and Pi-hole) are built from templates too, but these are
//! never offered for a Space.
//!
//! Where it fits:
//! - `store.rs` adds a stock template to the record if it is missing. `create.rs` asks here which
//!   template and which apps a new Space gets.
//! - Versions of files fetched from outside Alpine are in `pins.rs`.

use crate::look::{Color, Symbol};
use crate::{kits, SpaceManager};
use sealedoff_protocol::InstalledApp;
use std::collections::BTreeSet;

/// The system every template is built from: the signed Alpine base.
pub const BASE: &str = "alpine";

/// A template that SealedOff brings: its id and its recipe.
pub struct Stock {
    pub id: &'static str,
    /// The packages it is built from.
    pub packages: &'static [&'static str],
    /// The files it downloads from outside Alpine. Its builder may reach their hosts.
    pub fetch: &'static [&'static crate::kits::Fetch],
}

/// Stock templates, in the order the screen shows them. Every package is in Alpine v3.24's
/// aarch64 repository (checked against the catalog fetched on 2026-11-08).
pub const STOCK: &[Stock] = &[
    Stock {
        id: EVERYDAY_TEMPLATE,
        packages: &[
            "firefox",
            "libreoffice-writer",
            "libreoffice-calc",
            "thunderbird",
            "evince",
        ],
        fetch: &[],
    },
    Stock {
        id: "browser",
        packages: &["firefox"],
        fetch: &[],
    },
    Stock {
        id: "developer",
        packages: &["foot", "geany", "firefox"],
        fetch: &[],
    },
    Stock {
        id: EMPTY_TEMPLATE,
        packages: &[],
        fetch: &[],
    },
    // For the Vault: a password manager, and nothing that goes online.
    Stock {
        id: PASSWORDS_TEMPLATE,
        packages: &["keepassxc"],
        fetch: &[],
    },
];

/// The stock template a new Space starts on, unless its kind has one of its own.
pub const EVERYDAY_TEMPLATE: &str = "everyday";

/// The stock template that holds nothing: the signed base as it is.
pub const EMPTY_TEMPLATE: &str = "empty";

/// The stock template a Vault starts on.
pub const PASSWORDS_TEMPLATE: &str = "passwords";

/// The templates of the appliances. They are built and updated like the others while a Space uses
/// them, but never offered as a Space's own.
pub const APPLIANCE_STOCK: &[Stock] = &[
    Stock {
        id: crate::appliances::TOR_TEMPLATE,
        // Tor, and curl for the check of the exit over HTTPS (check.torproject.org answers nothing
        // else).
        packages: &["tor", "curl"],
        fetch: &[],
    },
    Stock {
        id: crate::appliances::VPN_TEMPLATE,
        // WireGuard's `wg`, the `ip` that makes a WireGuard link, OpenVPN, and curl for the check
        // of the exit.
        packages: &["wireguard-tools-wg", "iproute2-minimal", "openvpn", "curl"],
        fetch: &[],
    },
    Stock {
        id: crate::appliances::PIHOLE_TEMPLATE,
        // curl fetches the three pinned files; Pi-hole itself needs no package.
        packages: &["curl"],
        fetch: &[
            &crate::kits::PIHOLE_FTL,
            &crate::kits::PIHOLE_SCHEMA,
            &crate::kits::PIHOLE_LIST,
        ],
    },
    #[cfg(feature = "dev-hooks")]
    Stock {
        id: crate::appliances::VPN_TEST_TEMPLATE,
        // The local VPN test server: both servers, and a stand-in internet (dnsmasq, httpd).
        packages: &[
            "wireguard-tools-wg",
            "iproute2-minimal",
            "openvpn",
            "dnsmasq",
            "busybox-extras",
        ],
        fetch: &[],
    },
];

/// Returns the stock template `id`, which may also be an appliance's.
pub fn stock(id: &str) -> Option<&'static Stock> {
    STOCK.iter().chain(APPLIANCE_STOCK).find(|s| s.id == id)
}

/// Checks whether `id` is an appliance's template.
pub fn is_appliance_template(id: &str) -> bool {
    APPLIANCE_STOCK.iter().any(|s| s.id == id)
}

/// Checks whether an app belongs to the development checks. `scripts/build-space-image.sh --checks`
/// puts these into the image itself, so no template lists them, and they count as installed in
/// every template. In an image without them no such app can be started.
pub fn is_dev_app(id: &str) -> bool {
    id.starts_with("dev.sealedoff.")
}

/// Returns the apps that a new Space on a template has on: one for each package. That is the app
/// named like its package or, if there is none, every app the package brings, and never a
/// development app. Foot, for example, brings three entries (Foot, Foot Client, Foot Server), and a
/// new Space gets Foot.
pub fn default_apps(apps: &[InstalledApp]) -> Vec<String> {
    let mut out = Vec::new();
    let packages: BTreeSet<&str> = apps.iter().map(|a| a.package.as_str()).collect();
    for p in packages {
        let mine: Vec<&InstalledApp> = apps
            .iter()
            .filter(|a| a.package == p && !is_dev_app(&a.id))
            .collect();
        match mine.iter().find(|a| a.id == p) {
            Some(a) => out.push(a.id.clone()),
            None => out.extend(mine.iter().map(|a| a.id.clone())),
        }
    }
    out
}

/// Returns a stock template's colour.
pub fn stock_color(id: &str) -> Option<Color> {
    Some(match id {
        EVERYDAY_TEMPLATE => Color::Teal,
        "browser" => Color::Blue,
        "developer" => Color::Amber,
        EMPTY_TEMPLATE => Color::Graphite,
        PASSWORDS_TEMPLATE => Color::Green,
        _ => return None,
    })
}

/// Returns a stock template's symbol, one of the Space symbols.
pub fn stock_symbol(id: &str) -> Option<Symbol> {
    Some(match id {
        EVERYDAY_TEMPLATE => Symbol::Book,
        "browser" => Symbol::Globe,
        "developer" => Symbol::Code,
        EMPTY_TEMPLATE => Symbol::Spark,
        PASSWORDS_TEMPLATE => Symbol::Key,
        _ => return None,
    })
}

/// The package with which LibreOffice opens windows on Wayland. None of its apps asks for it, but
/// without it they look for an X server and end before a window opens.
const LIBREOFFICE_WINDOWS: &str = "libreoffice-gtk";

/// Returns `packages`, and with them what they need to open a window but don't ask for themselves.
pub(crate) fn with_companions(mut packages: Vec<String>) -> Vec<String> {
    let names = |p: &String| kits::package_name(p).to_string();
    if packages
        .iter()
        .any(|p| names(p).starts_with("libreoffice-"))
        && !packages.iter().any(|p| names(p) == LIBREOFFICE_WINDOWS)
    {
        packages.push(LIBREOFFICE_WINDOWS.into());
    }
    packages
}

impl SpaceManager {
    /// Returns the template a new Space of `kind` starts on. That is Everyday, except for the two
    /// kinds below. The user may choose another when making the Space.
    pub fn default_template(kind: crate::kinds::Kind) -> &'static str {
        match kind {
            // The Vault holds a password manager and never goes online.
            crate::kinds::Kind::Vault => PASSWORDS_TEMPLATE,
            // A persona needs a browser and Files.
            crate::kinds::Kind::Social => crate::personas::TEMPLATE,
            _ => EVERYDAY_TEMPLATE,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libreoffice_brings_its_windows() {
        let v = |p: &[&str]| p.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            with_companions(v(&["firefox", "libreoffice-calc"])),
            ["firefox", "libreoffice-calc", "libreoffice-gtk"]
        );
        // It is added once, and only for LibreOffice.
        let both = v(&["libreoffice-writer", "libreoffice-gtk"]);
        assert_eq!(with_companions(both.clone()), both);
        assert_eq!(with_companions(v(&["firefox"])), ["firefox"]);
    }

    #[test]
    fn a_new_space_turns_on_one_app_per_package() {
        let app = |id: &str, package: &str| InstalledApp {
            id: id.into(),
            name: id.into(),
            package: package.into(),
        };
        let apps = [
            app("dev.sealedoff.probe-client", "sealedoff-base"),
            app("firefox", "firefox"),
            app("foot", "foot"),
            app("footclient", "foot"),
            app("foot-server", "foot"),
            app("org.gnome.Evince", "evince"),
        ];
        assert_eq!(default_apps(&apps), ["org.gnome.Evince", "firefox", "foot"]);
    }

    #[test]
    fn every_stock_package_name_is_one_apk_accepts() {
        for s in STOCK.iter().chain(APPLIANCE_STOCK) {
            for p in s.packages {
                assert!(sealedoff_protocol::package_ok(p), "{}: {p}", s.id);
            }
        }
    }
}
