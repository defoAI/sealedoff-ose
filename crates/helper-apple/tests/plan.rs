// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the commands that make and delete a Space's macOS user.
//!
//! Nothing is run: each test gives the plan a made-up directory and looks at the commands that come
//! back.
//!
//! Where it fits:
//! - The plans are in `src/lib.rs`.

use sealedoff_helper_apple::*;

/// Returns a directory with these users (name and id), and with the group or without.
fn dir(users: &[(&str, u32)], group: bool) -> Directory {
    Directory {
        users: users.iter().map(|(n, u)| (n.to_string(), *u)).collect(),
        group_exists: group,
    }
}

#[test]
fn a_space_gets_a_hidden_user_that_cannot_log_in() {
    let (name, uid, cmds) =
        plan_create("client-acme", &dir(&[("_oahd", 441), ("user", 501)], false)).unwrap();
    assert_eq!(name, "_sealedoff_client_acme");
    assert_eq!(uid, 460);
    let text: Vec<String> = cmds.iter().map(|c| c.join(" ")).collect();
    assert!(
        text.contains(&"/usr/bin/dscl . -create /Groups/_sealedoff PrimaryGroupID 460".to_string())
    );
    for want in [
        "UserShell /usr/bin/false",
        "NFSHomeDirectory /var/empty",
        "IsHidden 1",
        "Password *",
        "UniqueID 460",
    ] {
        assert!(text.iter().any(|t| t.ends_with(want)), "missing {want}");
    }
}

#[test]
fn uids_are_the_lowest_free_in_range() {
    let d = dir(
        &[
            ("_sealedoff_work", 460),
            ("_sealedoff_money", 461),
            ("x", 463),
        ],
        true,
    );
    assert_eq!(plan_create("incognito", &d).unwrap().1, 462);
    // The group is there already, so it is not made a second time.
    assert!(!plan_create("incognito", &d)
        .unwrap()
        .2
        .iter()
        .any(|c| c.join(" ").contains("/Groups/")));
}

#[test]
fn the_range_can_fill_up() {
    let users: Vec<(String, u32)> = UID_RANGE.map(|u| (format!("u{u}"), u)).collect();
    let d = Directory {
        users,
        group_exists: true,
    };
    assert_eq!(plan_create("one-more", &d), Err(PlanError::NoFreeUid));
}

/// An id that could end the name or add another command is not a Space's id.
#[test]
fn ids_that_could_inject_are_refused() {
    for bad in ["", "Work", "a b", "../etc", "-rf", "x;rm", &"a".repeat(25)] {
        assert!(
            matches!(user_name(bad), Err(PlanError::BadSpaceId(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn create_twice_and_delete_missing_are_refused() {
    let d = dir(&[("_sealedoff_work", 460)], true);
    assert_eq!(
        plan_create("work", &d),
        Err(PlanError::Exists("_sealedoff_work".into()))
    );
    assert_eq!(
        plan_delete("money", &d),
        Err(PlanError::NotFound("_sealedoff_money".into()))
    );
    assert_eq!(
        plan_delete("work", &d).unwrap()[0].join(" "),
        "/usr/bin/dscl . -delete /Users/_sealedoff_work"
    );
}

#[test]
fn a_creation_that_failed_is_taken_back_but_never_what_was_there() {
    let text = |group: bool| -> Vec<String> {
        let cmds = undo_create("work", &dir(&[], group)).unwrap();
        cmds.iter().map(|c| c.join(" ")).collect()
    };
    let user = "/usr/bin/dscl . -delete /Users/_sealedoff_work";
    let group = "/usr/bin/dscl . -delete /Groups/_sealedoff";
    assert_eq!(text(false), [user, group]);
    assert_eq!(text(true), [user], "the group other Spaces use stays");
}

#[test]
fn directory_listing_parses() {
    assert!(Directory::has_group("admin\n_sealedoff\nstaff\n"));
    assert!(!Directory::has_group("admin\n_sealedoff_other\n"));
    let users = Directory::parse_users("_oahd   441\nuser    501\nbroken\n");
    assert_eq!(
        users,
        vec![("_oahd".to_string(), 441), ("user".to_string(), 501)]
    );
}
