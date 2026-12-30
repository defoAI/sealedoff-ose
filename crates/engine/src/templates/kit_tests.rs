// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests kits from the request in a Space to the template version that holds them.
//!
//! Where it fits:
//! - The kits are in `kits.rs`; these tests go through `prepare.rs` and `commit.rs`, with made-up
//!   builds from `testkit.rs` in place of a VM.

use super::{BuildRequest, Change, PASSWORDS_TEMPLATE};
use crate::kinds::Kind;
use crate::testkit::{app, built, built_kits, manager};

/// A kit goes into a template once, and is on only in the Space that asked for it. A kit from
/// outside Alpine first gives its Space a template of its own, and only that template's builder may
/// reach the kit's repository. A kit can be taken out after any number of updates.
#[test]
fn kits_go_into_one_space_and_come_out_after_updates() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let code = m
        .create_on(Kind::Coding, Some("Code"), "developer")
        .unwrap()
        .id;
    let other = m
        .create_on(Kind::Coding, Some("Other"), "developer")
        .unwrap()
        .id;
    let dev_apps = vec![
        app("foot", "foot"),
        app("geany", "geany"),
        app("firefox", "firefox"),
    ];
    m.prepare_build("developer", BuildRequest::default())
        .unwrap();
    let b = built(
        &m,
        "developer",
        1,
        &["foot", "geany", "firefox"],
        dev_apps.clone(),
        Change::Build,
    );
    m.commit_build(b).unwrap();

    // Python needs only packages from Alpine, so it goes into the shared template.
    let (tpl, req) = m.prepare_kit(&code, "python").unwrap();
    assert_eq!(
        tpl, "developer",
        "an Alpine kit needs no template of its own"
    );
    let job = m.prepare_build(&tpl, req).unwrap();
    assert_eq!(
        job.add,
        ["python3", "py3-pip", "git"],
        "foot is there already"
    );
    assert!(job.remove.is_empty() && job.hosts.is_empty());
    assert!(job
        .kit_write
        .iter()
        .any(|f| f.path.ends_with("sealedoff-kit-python.desktop")));
    assert!(job.always_write);
    let mut apps = dev_apps.clone();
    apps.push(app("sealedoff-kit-python", "kit-python"));
    // The build is recorded: the kit is on in Code, but not in the other Space.
    m.commit_build(built_kits(&m, "developer", 2, &["python"], apps.clone()))
        .unwrap();
    m.kit_added(&code, "python").unwrap();
    assert!(m
        .space(&code)
        .unwrap()
        .apps
        .contains(&"sealedoff-kit-python".to_string()));
    assert!(
        !m.space(&other)
            .unwrap()
            .apps
            .contains(&"sealedoff-kit-python".to_string()),
        "on in the Space that asked only"
    );
    assert_eq!(m.space(&code).unwrap().kits, ["python"]);

    // An update writes the kit again, and *Undo* then goes back over the update, not the kit.
    let job = m
        .prepare_build(
            "developer",
            BuildRequest {
                upgrade: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(job
        .kit_write
        .iter()
        .any(|f| f.path.ends_with("sealedoff-kit-python.desktop")));
    assert_eq!(job.kits, ["python"]);
    let mut b = built_kits(&m, "developer", 3, &["python"], apps.clone());
    b.change = Change::Update;
    m.commit_build(b).unwrap();
    // The kit can still be taken out: by name, keeping what the template itself holds.
    let (tpl, req) = m
        .remove_kit(&code, "python")
        .unwrap()
        .expect("nobody else has it on");
    assert!(!m
        .space(&code)
        .unwrap()
        .apps
        .contains(&"sealedoff-kit-python".to_string()));
    let job = m.prepare_build(&tpl, req).unwrap();
    assert_eq!(job.remove, ["python3", "py3-pip", "git"]);
    assert!(job
        .kit_remove
        .iter()
        .any(|p| p.ends_with("sealedoff-kit-python.desktop")));
    m.commit_build(built_kits(&m, "developer", 4, &[], dev_apps.clone()))
        .unwrap();
    assert!(m
        .templates()
        .iter()
        .find(|t| t.id == "developer")
        .unwrap()
        .kits
        .is_empty());

    // Claude Code comes from Anthropic's repository, so the Space Code gets a template of its own.
    let (tpl, req) = m.prepare_kit(&code, "claude").unwrap();
    assert_ne!(tpl, "developer");
    assert_eq!(
        m.space(&code).unwrap().template.as_deref(),
        Some(tpl.as_str())
    );
    assert_eq!(
        m.space(&other).unwrap().template.as_deref(),
        Some("developer")
    );
    let job = m.prepare_build(&tpl, req).unwrap();
    assert_eq!(
        job.add,
        [
            "claude-code@anthropic",
            "bash",
            "git",
            "github-cli",
            "git-lfs",
            "nodejs",
            "npm",
            "python3",
            "py3-pip",
            "ripgrep",
            "openssh-client-default"
        ]
    );
    assert_eq!(job.hosts, ["downloads.claude.ai"]);
    assert!(job
        .kit_write
        .iter()
        .any(|f| f.path == "/etc/apk/keys/claude-code.rsa.pub"));
    assert!(job
        .kit_write
        .iter()
        .any(|f| f.path == "/etc/claude-code/managed-settings.json"));
    let mut apps = dev_apps.clone();
    apps.push(app("sealedoff-kit-claude", "kit-claude"));
    m.commit_build(built_kits(&m, &tpl, 5, &["claude"], apps))
        .unwrap();
    // The Space has its own template now, so a second kit from outside needs no other copy.
    assert!(
        m.set_without_asking(&code, true).is_err(),
        "no assistant on yet"
    );
    m.kit_added(&code, "claude").unwrap();
    let everyday_out = m.space(&code).unwrap().settings().paste_out;
    m.set_without_asking(&code, true).unwrap();
    assert!(m.without_asking(&code));
    // While the assistant works without asking, a paste out of Code asks first.
    assert_eq!(
        everyday_out,
        sealedoff_policy::Verdict::Ask,
        "it asks whatever its assistant does"
    );
    m.set_level(&code, sealedoff_policy::Level::Everyday)
        .unwrap();
    assert_eq!(
        m.space(&code).unwrap().settings().paste_out,
        sealedoff_policy::Verdict::Ask
    );
    m.set_without_asking(&code, false).unwrap();
    assert_eq!(
        m.space(&code).unwrap().settings().paste_out,
        sealedoff_policy::Verdict::Allow
    );
    m.set_without_asking(&code, true).unwrap();

    // The kit is not offered to a Space that can never go online.
    let vault = m
        .create_on(Kind::Vault, None, PASSWORDS_TEMPLATE)
        .unwrap()
        .id;
    assert_eq!(
        m.kit_refusal(&vault, "claude").unwrap(),
        Some(crate::kits::Refusal::NoInternet)
    );
    assert_eq!(m.kit_refusal(&vault, "photos").unwrap(), None);
    // The Development kit takes the place of the coding assistant's kit.
    assert_eq!(m.kit_refusal(&code, "dev").unwrap(), None);
    assert_eq!(
        m.kit_refusal(&vault, "dev").unwrap(),
        Some(crate::kits::Refusal::NoInternet)
    );

    // Started with the switch on, the Space gets a snapshot first, to go back to.
    m.start(&code).unwrap();
    m.lock(&code).unwrap();
    assert!(m.before_assistant(&code).is_some());

    // The kit is taken out by package name, never by tag, and the switch goes with it.
    let (tpl, req) = m.remove_kit(&code, "claude").unwrap().unwrap();
    assert!(!m.without_asking(&code));
    let job = m.prepare_build(&tpl, req).unwrap();
    assert!(job.remove.contains(&"claude-code".to_string()));
    assert!(
        job.hosts.is_empty(),
        "nothing to fetch from Anthropic to take it out"
    );
    assert!(job
        .kit_remove
        .iter()
        .any(|p| p == "/etc/apk/repositories.d/sealedoff-kit-claude.list"));
}

/// The Development kit's download goes into the Space's own template, only that template's builder
/// may reach its hosts, and it goes when the kit is taken out.
#[test]
fn the_development_kit_downloads_its_editor_and_takes_it_out_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let code = m
        .create_on(Kind::Coding, Some("Code"), "developer")
        .unwrap()
        .id;
    let dev_apps = vec![app("foot", "foot"), app("firefox", "firefox")];
    m.prepare_build("developer", BuildRequest::default())
        .unwrap();
    m.commit_build(built(
        &m,
        "developer",
        1,
        &["foot", "geany", "firefox"],
        dev_apps.clone(),
        Change::Build,
    ))
    .unwrap();
    // Adding the kit makes a template for this Space, whose build downloads the editor from GitHub.
    let (tpl, req) = m.prepare_kit(&code, "dev").unwrap();
    assert_ne!(tpl, "developer", "a template of its own");
    let job = m.prepare_build(&tpl, req).unwrap();
    assert_eq!(job.kit_fetch.len(), 1);
    assert_eq!(job.kit_fetch[0].name, "vscodium");
    assert!(job.kit_unfetch.is_empty());
    assert!(job.hosts.contains(&"github.com".to_string()));
    assert!(job.add.contains(&"curl".to_string()));
    assert!(job
        .kit_write
        .iter()
        .any(|f| f.path == "/usr/share/applications/sealedoff-kit-dev.claude.desktop"));
    // Built, the kit's two entries are on in the Space.
    let mut apps = dev_apps.clone();
    apps.push(app("sealedoff-kit-dev", "kit-dev"));
    apps.push(app("sealedoff-kit-dev.claude", "kit-dev"));
    m.commit_build(built_kits(&m, &tpl, 2, &["dev"], apps))
        .unwrap();
    m.kit_added(&code, "dev").unwrap();
    let on = &m.space(&code).unwrap().apps;
    assert!(on.contains(&"sealedoff-kit-dev".to_string()));
    assert!(on.contains(&"sealedoff-kit-dev.claude".to_string()));
    // A later build lists the download again, and the builder skips it if it has the file already.
    let job = m.prepare_build(&tpl, BuildRequest::default()).unwrap();
    assert_eq!(job.kit_fetch.len(), 1);
    m.build_failed(&tpl, &crate::EngineError::Build("not run".into()));
    // When the kit is taken out, its folder is removed and its builds no longer reach GitHub.
    let (tpl2, req) = m
        .remove_kit(&code, "dev")
        .unwrap()
        .expect("nobody else has it on");
    assert_eq!(tpl2, tpl);
    let job = m.prepare_build(&tpl, req).unwrap();
    assert!(job.kit_fetch.is_empty());
    assert_eq!(job.kit_unfetch, ["vscodium"]);
    assert!(job.hosts.is_empty());
}

/// A reset to stock leaves nothing of a kit; removing a kit's entry from the template's apps takes
/// the kit out; only listed kits are accepted.
#[test]
fn reset_and_app_removal_take_kits_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let code = m
        .create_on(Kind::Coding, Some("Code"), "developer")
        .unwrap()
        .id;
    let dev_apps = vec![
        app("foot", "foot"),
        app("geany", "geany"),
        app("firefox", "firefox"),
    ];
    m.prepare_build("developer", BuildRequest::default())
        .unwrap();
    m.commit_build(built(
        &m,
        "developer",
        1,
        &["foot", "geany", "firefox"],
        dev_apps.clone(),
        Change::Build,
    ))
    .unwrap();
    // Put a kit into the shared template.
    let (tpl, req) = m.prepare_kit(&code, "photos").unwrap();
    m.prepare_build(&tpl, req).unwrap();
    m.commit_build(built_kits(
        &m,
        "developer",
        2,
        &["photos"],
        dev_apps.clone(),
    ))
    .unwrap();
    // A reset takes it out.
    let reset = m.reset_request("developer").unwrap();
    assert_eq!(reset.remove_kits, ["photos"]);
    // So does removing its entry, with the packages that only the kit needs.
    let job = m
        .prepare_build(
            "developer",
            BuildRequest {
                remove: vec!["kit-photos".into()],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(job.kits, Vec::<String>::new());
    assert_eq!(job.remove, ["gimp", "inkscape"]);
    m.build_failed("developer", &crate::EngineError::Build("test".into()));
    // A kit that SealedOff does not know is refused.
    assert!(m
        .prepare_build(
            "developer",
            BuildRequest {
                add_kits: vec!["nope".into()],
                ..Default::default()
            }
        )
        .is_err());
}
