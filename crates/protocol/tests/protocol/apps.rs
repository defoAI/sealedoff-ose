// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the limits of the messages about apps, packages and kits.
//!
//! Where it fits:
//! - The limits are in `src/messages/apps.rs` and `src/messages/kits.rs`.

use crate::samples::*;
use sealedoff_protocol::*;

/// A builder's progress is never past its end, and its end is within the limit.
#[test]
fn progress_is_checked_for_range() {
    let p = |done, total| GuestMsg::Progress {
        stage: Stage::Packages,
        done,
        total,
    };
    assert!(p(0, 0).validate().is_ok());
    assert!(p(338, 338).validate().is_ok());
    assert!(p(339, 338).validate().is_err(), "never past the end");
    assert!(p(0, MAX_PROGRESS + 1).validate().is_err());
}

/// An icon has exactly the pixels of one size, and never the bytes of an image file. A full message
/// of them fits a frame.
#[test]
fn icons_are_exactly_64_by_64_pixels_and_fit_a_frame() {
    // The Mac takes pixels of one size, so it reads no image file.
    assert_eq!(ICON_BYTES, 64 * 64 * 4);
    let full = GuestMsg::Icons {
        icons: vec![icon(&"a".repeat(128)); MAX_ICONS],
        last: true,
    };
    assert!(full.validate().is_ok());
    assert!(
        encode(&full).is_ok(),
        "three icons with the longest ids fit one frame"
    );
    for bad in [
        AppIcon {
            rgba: vec![0; ICON_BYTES - 1],
            ..icon("firefox")
        },
        AppIcon {
            rgba: vec![0; ICON_BYTES + 4],
            ..icon("firefox")
        },
        AppIcon {
            rgba: b"\x89PNG\r\n\x1a\n".to_vec(),
            ..icon("firefox")
        },
        AppIcon {
            id: "../firefox".into(),
            ..icon("x")
        },
        AppIcon {
            id: String::new(),
            ..icon("x")
        },
    ] {
        let m = GuestMsg::Icons {
            icons: vec![bad],
            last: true,
        };
        assert!(m.validate().is_err());
    }
    let too_many = GuestMsg::Icons {
        icons: vec![icon("firefox"); MAX_ICONS + 1],
        last: true,
    };
    assert!(too_many.validate().is_err());
}

/// A catalog with the longest texts in every language is sent in parts that each fit a frame.
#[test]
fn a_catalog_in_every_language_goes_in_parts_that_fit() {
    let full = CatalogEntry {
        name: "n".repeat(MAX_APP_NAME),
        summary: "s".repeat(MAX_SUMMARY),
        translated: CATALOG_LANGUAGES
            .iter()
            .map(|l| Translated {
                lang: l.to_string(),
                name: Some("n".repeat(MAX_APP_NAME)),
                summary: Some("s".repeat(MAX_SUMMARY)),
            })
            .collect(),
        ..firefox_entry()
    };
    for (one, many) in [(full, 250), (firefox_entry(), 250)] {
        let parts = CatalogEntry::batches(vec![one; many]);
        assert_eq!(parts.iter().map(Vec::len).sum::<usize>(), many);
        for entries in parts {
            let m = GuestMsg::Catalog {
                entries,
                last: false,
            };
            assert!(encode(&m).is_ok());
        }
    }
}

/// Every field of a guest's list of apps is checked, and a builder is sent only names of packages,
/// never an option or a path.
#[test]
fn app_lists_and_package_changes_are_checked() {
    let bad_apps = [
        InstalledApp {
            id: "../etc/passwd".into(),
            ..firefox_installed()
        },
        InstalledApp {
            id: ".hidden".into(),
            ..firefox_installed()
        },
        InstalledApp {
            name: "Fire\u{1b}[2Jfox".into(),
            ..firefox_installed()
        },
        InstalledApp {
            name: String::new(),
            ..firefox_installed()
        },
        InstalledApp {
            package: "--allow-untrusted".into(),
            ..firefox_installed()
        },
    ];
    for a in bad_apps {
        let m = GuestMsg::Apps {
            apps: vec![a.clone()],
            last: true,
        };
        assert!(m.validate().is_err(), "{a:?}");
    }
    let bad_entries = [
        CatalogEntry {
            summary: "x".repeat(MAX_SUMMARY + 1),
            ..firefox_entry()
        },
        CatalogEntry {
            name: "Line\nbreak".into(),
            ..firefox_entry()
        },
        CatalogEntry {
            categories: vec!["a b".into()],
            ..firefox_entry()
        },
        CatalogEntry {
            categories: vec!["A".into(); 5],
            ..firefox_entry()
        },
        CatalogEntry {
            package: "Firefox".into(),
            ..firefox_entry()
        },
        // Translations: a language that is not on the list, one that comes twice, a text of two
        // lines, and one that is too long.
        CatalogEntry {
            translated: vec![said("xx", "Firefox")],
            ..firefox_entry()
        },
        CatalogEntry {
            translated: vec![said("de", "Feuerfuchs"), said("de", "Firefox")],
            ..firefox_entry()
        },
        CatalogEntry {
            translated: vec![said("de", "Zeile\nzwei")],
            ..firefox_entry()
        },
        CatalogEntry {
            translated: vec![said("de", &"n".repeat(MAX_APP_NAME + 1))],
            ..firefox_entry()
        },
    ];
    for e in bad_entries {
        let m = GuestMsg::Catalog {
            entries: vec![e.clone()],
            last: true,
        };
        assert!(m.validate().is_err(), "{e:?}");
    }
    let too_many = GuestMsg::Catalog {
        entries: vec![firefox_entry(); MAX_BATCH + 1],
        last: true,
    };
    assert!(too_many.validate().is_err());
    // A full batch of the longest English entries fits a frame.
    let long = CatalogEntry {
        name: "n".repeat(MAX_APP_NAME),
        summary: "s".repeat(MAX_SUMMARY),
        ..firefox_entry()
    };
    let full = GuestMsg::Catalog {
        entries: vec![long; MAX_BATCH],
        last: true,
    };
    assert!(full.validate().is_ok());
    assert!(encode(&full).is_ok());

    let ok = HostMsg::SystemChange {
        add: vec!["firefox".into(), "font-dejavu".into(), "gtk+3.0".into()],
        remove: vec![],
    };
    assert!(ok.validate().is_ok());
    for bad in [
        "-X",
        "--repository=http://evil",
        "/tmp/x.apk",
        "Firefox",
        "a b",
        "",
    ] {
        let m = HostMsg::SystemChange {
            add: vec![bad.into()],
            remove: vec![],
        };
        assert!(m.validate().is_err(), "{bad}");
    }
    assert!(HostMsg::SystemChange {
        add: vec![],
        remove: vec![]
    }
    .validate()
    .is_err());
    let many = HostMsg::SystemChange {
        add: vec!["a".into(); MAX_PACKAGES + 1],
        remove: vec![],
    };
    assert!(many.validate().is_err());
    // A package from a tagged repository is added by name and tag, and removed by name only. The
    // tag is a plain word.
    assert!(HostMsg::SystemChange {
        add: vec!["claude-code@anthropic".into()],
        remove: vec![],
    }
    .validate()
    .is_ok());
    for bad in [
        "claude-code@",
        "@anthropic",
        "claude-code@Anthropic",
        "a@b@c",
        "x@a/b",
    ] {
        let m = HostMsg::SystemChange {
            add: vec![bad.into()],
            remove: vec![],
        };
        assert!(m.validate().is_err(), "{bad}");
    }
    assert!(HostMsg::SystemChange {
        add: vec![],
        remove: vec!["claude-code@anthropic".into()],
    }
    .validate()
    .is_err());
    assert!(HostMsg::Launch {
        app_id: "org.gnome.Evince".into()
    }
    .validate()
    .is_ok());
    assert!(HostMsg::Launch {
        app_id: "../x".into()
    }
    .validate()
    .is_err());
}

/// A kit writes small files only, directly inside a few system folders.
#[test]
fn kit_files_stay_in_their_folders() {
    let file = |path: &str| KitFile {
        path: path.into(),
        mode: 0o644,
        data: b"x".to_vec(),
    };
    for good in [
        "/etc/apk/repositories.d/sealedoff-kit-claude.list",
        "/etc/apk/keys/claude-code.rsa.pub",
        "/usr/share/applications/sealedoff-kit-python.desktop",
        "/etc/claude-code/managed-settings.json",
    ] {
        let m = HostMsg::KitFiles {
            write: vec![file(good)],
            remove: vec![],
        };
        assert!(m.validate().is_ok(), "{good}");
        assert!(HostMsg::KitFiles {
            write: vec![],
            remove: vec![good.into()],
        }
        .validate()
        .is_ok());
    }
    for bad in [
        "/etc/apk/repositories",
        "/etc/apk/keys/../repositories",
        "/etc/apk/keys/.hidden",
        "/etc/apk/keys/sub/key.pub",
        "/root/.bashrc",
        "/etc/shadow",
        "etc/apk/keys/k.pub",
        "/etc/apk/keys/",
        "/etc/claude-code/a b.json",
    ] {
        let m = HostMsg::KitFiles {
            write: vec![file(bad)],
            remove: vec![],
        };
        assert!(m.validate().is_err(), "{bad}");
    }
    let setuid = KitFile {
        mode: 0o4755,
        ..file("/etc/claude-code/x")
    };
    assert!(!setuid.ok());
    let big = KitFile {
        data: vec![0; MAX_KIT_FILE + 1],
        ..file("/etc/claude-code/x")
    };
    assert!(!big.ok());
    let many = HostMsg::KitFiles {
        write: vec![file("/etc/claude-code/x"); MAX_KIT_FILES + 1],
        remove: vec![],
    };
    assert!(many.validate().is_err());
    let full = HostMsg::KitFiles {
        write: (0..4)
            .map(|i| KitFile {
                data: vec![b'a'; MAX_KIT_FILE],
                ..file(&format!("/etc/claude-code/f{i}"))
            })
            .collect(),
        remove: vec![],
    };
    assert!(encode(&full).is_ok(), "four full files fit one frame");
}

/// A kit's download has one HTTPS address, a size and a hash, and a folder with a plain name.
#[test]
fn kit_downloads_are_pinned() {
    let good = KitFetch {
        name: "vscodium".into(),
        url: "https://github.com/VSCodium/vscodium/releases/download/1.0/v.tar.gz".into(),
        sha256: "bfb155fb897a3162913b4a27c1710952191500a1e53cc0454364171d1b936581".into(),
        size: 102_550_126,
        form: FetchForm::Archive,
    };
    let m = |f: KitFetch| HostMsg::KitFetch {
        fetch: vec![f],
        remove: vec![],
    };
    assert!(m(good.clone()).validate().is_ok());
    for bad in [
        KitFetch {
            url: "http://github.com/x.tar.gz".into(),
            ..good.clone()
        },
        KitFetch {
            url: "https://github.com/x y.tar.gz".into(),
            ..good.clone()
        },
        KitFetch {
            url: "https://github.com/$(id).tar.gz".into(),
            ..good.clone()
        },
        KitFetch {
            url: "https:///x.tar.gz".into(),
            ..good.clone()
        },
        KitFetch {
            name: "../etc".into(),
            ..good.clone()
        },
        KitFetch {
            name: "VS".into(),
            ..good.clone()
        },
        KitFetch {
            sha256: "BFB1".into(),
            ..good.clone()
        },
        KitFetch {
            sha256: good.sha256.to_uppercase(),
            ..good.clone()
        },
        KitFetch {
            size: 0,
            ..good.clone()
        },
        KitFetch {
            size: MAX_KIT_FETCH + 1,
            ..good.clone()
        },
    ] {
        assert!(m(bad.clone()).validate().is_err(), "{bad:?}");
    }
    let none = HostMsg::KitFetch {
        fetch: vec![],
        remove: vec![],
    };
    assert!(none.validate().is_err());
    let rm = |n: &str| HostMsg::KitFetch {
        fetch: vec![],
        remove: vec![n.into()],
    };
    assert!(rm("vscodium").validate().is_ok());
    assert!(rm("..").validate().is_err() && rm("/opt").validate().is_err());
    let many = HostMsg::KitFetch {
        fetch: vec![good; MAX_KIT_FETCHES + 1],
        remove: vec![],
    };
    assert!(many.validate().is_err());
}

/// Only an app that a kit added is started with the kit's settings.
#[test]
fn only_a_kit_entry_is_launched_as_a_kit() {
    let ok = HostMsg::LaunchKit {
        app_id: "sealedoff-kit-claude".into(),
        without_asking: true,
        project: None,
    };
    assert!(ok.validate().is_ok());
    for bad in ["firefox", "sealedoff-kit-../x", ""] {
        let m = HostMsg::LaunchKit {
            app_id: bad.into(),
            without_asking: false,
            project: None,
        };
        assert!(m.validate().is_err(), "{bad}");
    }
}

/// The name of a project reaches a shell script in the Space, so only GitHub's own form is
/// accepted.
///
/// The crate of the Space file has a copy of this rule. The two must agree on every case here, and
/// on every text of up to four characters made from those that decide.
#[test]
fn only_a_github_project_goes_with_a_kit() {
    let m = |p: &str| HostMsg::LaunchKit {
        app_id: "sealedoff-kit-dev.claude".into(),
        without_asking: false,
        project: Some(p.into()),
    };
    for good in ["acme/billing", "a-b/c_d.e", "A1/x"] {
        assert!(m(good).validate().is_ok(), "{good}");
        assert!(sealedoff_spacefile::card::project_ok(good), "{good}");
    }
    for bad in [
        "",
        "acme",
        "acme/",
        "/x",
        "acme/../x",
        "acme/.git",
        "acme/-x",
        "-a/x",
        "a/b/c",
        "a/b c",
        "a/$(id)",
        "a/b;id",
        "a/b\nid",
        "https://github.com/a/b",
    ] {
        assert!(m(bad).validate().is_err(), "{bad}");
        assert!(!sealedoff_spacefile::card::project_ok(bad), "{bad}");
    }
    let mut short = vec![String::new()];
    for _ in 0..4 {
        let longer = short
            .iter()
            .flat_map(|s| "a/-._ ".chars().map(move |c| format!("{s}{c}")));
        short = longer.chain(short.iter().cloned()).collect();
    }
    let long = |o: usize, n: usize| format!("{}/{}", "o".repeat(o), "n".repeat(n));
    for p in short
        .into_iter()
        .chain([long(39, 100), long(40, 1), long(1, 101)])
    {
        let theirs = sealedoff_spacefile::card::project_ok(&p);
        assert_eq!(project_ok(&p), theirs, "{p}");
    }
}

/// The agent reads the start of a kit's app exactly as the engine sent it, with a project and
/// without. A frame that is one byte short would make the agent close the connection.
#[test]
fn a_kit_start_arrives_as_it_was_sent() {
    for project in [None, Some("acme/billing".to_string())] {
        let m = HostMsg::LaunchKit {
            app_id: "sealedoff-kit-dev.claude".into(),
            without_asking: true,
            project,
        };
        let mut d = Decoder::<HostMsg>::new();
        d.push(&encode(&m).unwrap());
        assert_eq!(d.next_msg().unwrap(), Some(m));
        assert_eq!(d.next_msg().unwrap(), None);
    }
}

/// The list of what an update changed holds only names and versions, one batch at a time.
#[test]
fn what_an_update_changed_is_held_to_names_and_versions() {
    use sealedoff_protocol::{GuestMsg, Validate, MAX_BATCH};
    let updated = |changes| GuestMsg::Updated {
        changes,
        last: true,
    };
    assert!(updated(vec![]).validate().is_ok());
    assert!(updated(vec![package_change("firefox", "1-r0", "2-r0")])
        .validate()
        .is_ok());
    assert!(updated(vec![package_change("new", "", "1-r0")])
        .validate()
        .is_ok());
    for bad in [
        package_change("", "1", "2"),
        package_change("same", "1-r0", "1-r0"),
        package_change("two words", "1", "2"),
        package_change("line\nbreak", "1", "2"),
        package_change("long", "1", &"9".repeat(65)),
    ] {
        assert!(updated(vec![bad.clone()]).validate().is_err(), "{bad:?}");
    }
    let many = vec![package_change("a", "1", "2"); MAX_BATCH + 1];
    assert!(updated(many).validate().is_err());
}

#[test]
fn a_services_report_names_each_once_and_a_tool_is_plain() {
    let one = |service, in_use| ServiceInfo {
        service,
        state: ServiceState::Running,
        in_use,
    };
    let ok = |list: Vec<ServiceInfo>| encode(&GuestMsg::Services { list }).is_ok();
    assert!(ok(vec![one(Service::Docker, 3), one(Service::Postgres, 0)]));
    assert!(!ok(vec![one(Service::Docker, 3), one(Service::Docker, 0)]));
    assert!(!ok(vec![one(Service::Docker, MAX_IN_USE + 1)]));
    let twice = vec![Service::Docker, Service::Docker];
    assert!(encode(&HostMsg::Services { run: twice }).is_err());

    let tool = |name: &str, summary: &str, command: &str| {
        let commands = vec![command.to_string()];
        let (name, summary) = (name.into(), summary.into());
        ToolEntry {
            name,
            summary,
            commands,
        }
        .ok()
    };
    assert!(tool("libpq-dev", "", "pg_config"));
    assert!(!tool("--root", "", "a"));
    assert!(!tool("a", "two\nlines", "a"));
    assert!(!tool("a", "", "-rf"));

    // A list with the largest packages there may be still goes in messages that each fit.
    let large = ToolEntry {
        name: "large".into(),
        summary: "x".repeat(200),
        commands: (0..MAX_TOOL_COMMANDS).map(|i| format!("{i:048}")).collect(),
    };
    for entries in ToolEntry::batches(vec![large; 20]) {
        assert!(encode(&GuestMsg::Tools {
            entries,
            last: false
        })
        .is_ok());
    }
}
