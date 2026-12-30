// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests reading a project's folder, with real folders and real Git.
//!
//! Where it fits: these are the tests of `mod.rs` and `copy.rs`; `git.rs` has its own.

use super::copy::{Given, Miss};
use super::*;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;

struct Mac {
    _d: tempfile::TempDir,
    home: PathBuf,
    own: PathBuf,
}
impl Mac {
    fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().canonicalize().unwrap().join("home");
        let own = home.join("Library/Application Support/SealedOff");
        for p in [
            &own,
            &home.join(".ssh"),
            &home.join("Code/shop"),
            &home.join("Library/Mobile Documents/x/app"),
        ] {
            fs::create_dir_all(p).unwrap();
        }
        Mac { _d: d, home, own }
    }
    fn shop(&self) -> PathBuf {
        self.home.join("Code/shop")
    }
    fn look(&self, at: &Path) -> Result<Project, Refused> {
        self.with(at, false)
    }
    fn with(&self, at: &Path, all: bool) -> Result<Project, Refused> {
        Project::look(at, &self.home, &self.own, all, &AtomicBool::new(false))
    }
}
/// Copies a project to `to` as `copy_into` does, but in one try and to the Mac's own disk. `before` runs
/// before each entry, with its path. Returns what was left out late.
fn write_with(p: &Project, to: &Path, before: &mut dyn FnMut(&str)) -> Result<Vec<String>, Miss> {
    let go = AtomicBool::new(false);
    fs::create_dir_all(to).unwrap();
    let mut modes = Vec::new();
    let list = p.agreed_list(&go)?;
    let left = p.send(&list, &go, &mut |path, mode, _, g| {
        before(path);
        let at = to.join(path);
        match g {
            Given::Folder => {
                fs::create_dir(&at).unwrap();
                modes.push((at, mode));
            }
            Given::File { size, bytes } => {
                let mut b = Vec::new();
                bytes.read_to_end(&mut b).unwrap();
                assert_eq!(b.len() as u64, size);
                fs::write(&at, b).unwrap();
                fs::set_permissions(&at, fs::Permissions::from_mode(mode)).unwrap();
            }
            Given::Link { to } => symlink(std::str::from_utf8(to).unwrap(), &at).unwrap(),
        }
        Ok(())
    })?;
    for (at, mode) in modes.iter().rev() {
        fs::set_permissions(at, fs::Permissions::from_mode(*mode)).unwrap();
    }
    Ok(left)
}

fn write(p: &Project, to: &Path) -> Result<Vec<String>, Miss> {
    write_with(p, to, &mut |_| {})
}

/// Every entry with its mode, and where it points if it is a link.
fn entries(p: &Project) -> Vec<(String, u32, String)> {
    let mut got = Vec::new();
    p.send(&p.list, &AtomicBool::new(false), &mut |path, mode, _, g| {
        let to = match g {
            Given::Link { to } => String::from_utf8(to.to_vec()).unwrap(),
            _ => String::new(),
        };
        got.push((path.to_string(), mode, to));
        Ok(())
    })
    .unwrap();
    got
}

fn git(at: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .current_dir(at)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn a_repository_is_the_same_afterwards() {
    let m = Mac::new();
    let lib = m.home.join("Code/lib");
    fs::create_dir(&lib).unwrap();
    git(&lib, &["init", "-q"]);
    fs::write(lib.join("l"), "l").unwrap();
    git(&lib, &["add", "."]);
    git(&lib, &["commit", "-qm", "l"]);
    let s = m.shop();
    git(&s, &["init", "-q"]);
    fs::write(s.join("run.sh"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(s.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(s.join("-rf"), "x").unwrap();
    fs::write(s.join("ガイド ü 旅.txt"), "x").unwrap();
    fs::write(s.join(".env"), "K=1").unwrap();
    fs::create_dir(s.join("bin")).unwrap();
    symlink("../run.sh", s.join("bin/run")).unwrap();
    git(
        &s,
        &[
            "submodule",
            "add",
            "-q",
            lib.to_str().unwrap(),
            "vendor/lib",
        ],
    );
    git(&s, &["add", "."]);
    git(&s, &["commit", "-qm", "all"]);
    git(&s, &["worktree", "add", "-q", "../second"]);
    let p = m.look(&s).unwrap();
    assert!(p.list.left_out.is_empty(), "{:?}", p.list.left_out);
    assert_eq!(p.list.hidden, [".env", ".git", ".gitmodules"]);
    let to = m.home.join("copy");
    write(&p, &to).unwrap();
    assert_eq!(git(&to, &["status", "--porcelain"]), "");
    git(&to, &["fsck", "--strict"]);
    assert_eq!(
        fs::read_link(to.join("bin/run")).unwrap(),
        Path::new("../run.sh")
    );
    assert_eq!(
        fs::metadata(to.join("run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    assert_eq!(
        m.look(&m.home.join("Code/second")).err(),
        Some(Refused::Worktree)
    );
}

#[test]
fn places_that_are_no_project_are_refused_also_through_a_link() {
    let m = Mac::new();
    let h = &m.home;
    let l = h.join("Code/link");
    for at in [
        h.clone(),
        h.parent().unwrap().into(),
        h.join("Library"),
        h.join("library"),
        h.join(".ssh"),
        m.own.clone(),
        m.own.parent().unwrap().into(),
        h.join("Library/Mobile Documents"),
        "/".into(),
        "/Users".into(),
        "/Volumes".into(),
        "/private".into(),
        "/etc".into(),
        "/usr".into(),
        "/Applications".into(),
        "/System/Library".into(),
        "/Library".into(),
    ] {
        if !at.exists() {
            continue;
        }
        assert_eq!(m.look(&at).err(), Some(Refused::Place), "{at:?}");
        let _ = fs::remove_file(&l);
        symlink(&at, &l).unwrap();
        assert_eq!(m.look(&l).err(), Some(Refused::Place), "a link to {at:?}");
    }
    assert!(m.look(&h.join("Library/Mobile Documents/x/app")).is_ok());
    assert!(m.look(&m.shop()).is_ok());
}

#[test]
fn links_that_lead_out_and_what_is_no_file_are_left_out() {
    let m = Mac::new();
    let s = m.shop();
    fs::create_dir_all(s.join("a/b")).unwrap();
    for (at, to) in [
        ("out", "../x"),
        ("abs", "/etc/passwd"),
        ("a/b/up", "../../../x"),
        ("a/tricky", "b/../../../x"),
        ("a/b/ok", "../../a"),
        ("ok", "a/b"),
        ("top", "."),
    ] {
        symlink(to, s.join(at)).unwrap();
    }
    fs::write(s.join("bad\nname"), "").unwrap();
    fs::write(s.join("un\u{202E}seen"), "").unwrap();
    // The socket's own path is too long for this folder, so a pipe stands for what is no file.
    assert!(Command::new("mkfifo")
        .arg(s.join("pipe"))
        .status()
        .unwrap()
        .success());
    let p = m.look(&s).unwrap();
    let mut out: Vec<_> = p.list.left_out.iter().map(|l| l.as_str()).collect();
    out.sort();
    assert_eq!(
        out,
        [
            "a/b/up",
            "a/tricky",
            "abs",
            "bad\u{FFFD}name",
            "out",
            "pipe",
            "un\u{FFFD}seen"
        ]
    );
    assert_eq!(p.list.entries(), 5);
}

#[test]
fn only_what_gitignore_names_can_be_made_again() {
    let m = Mac::new();
    let s = m.shop();
    for d in [
        "node_modules/x",
        "build",
        "web/dist",
        "web/build",
        "web/target",
        "keep/node_modules",
    ] {
        fs::create_dir_all(s.join(d)).unwrap();
        fs::write(s.join(d).join("f"), "1").unwrap();
    }
    fs::write(
        s.join(".gitignore"),
        "# x\nnode_modules/\n/build\n**/dist\n*.log\n",
    )
    .unwrap();
    fs::write(s.join("keep/.gitignore"), "!node_modules\n").unwrap();
    let p = m.look(&s).unwrap();
    let a: Vec<_> = p
        .list
        .again
        .iter()
        .map(|a| (a.path.as_str(), a.files))
        .collect();
    assert_eq!(a, [("build", 1), ("node_modules", 1), ("web/dist", 1)]);
    assert!(p.list.entries.iter().any(|e| e.path == "web/build/f"));
    assert!(p
        .list
        .entries
        .iter()
        .any(|e| e.path == "keep/node_modules/f"));
    // Only what is of use in Linux can come too, and it is named all the same.
    let all = m.with(&s, true).unwrap();
    assert_eq!(all.list.again, p.list.again);
    assert_eq!(all.list.files, p.list.files + 2, "build and web/dist");
}

#[test]
fn too_deep_is_refused_and_stop_stops() {
    let m = Mac::new();
    let s = m.shop();
    let deep = |n| s.join(vec!["d"; n].join("/"));
    fs::create_dir_all(deep(MAX_DEPTH)).unwrap();
    assert!(m.look(&s).is_ok());
    fs::create_dir_all(deep(MAX_DEPTH + 1)).unwrap();
    assert_eq!(m.look(&s).err(), Some(Refused::TooMany));
    assert_eq!(
        Project::look(&s, &m.home, &m.own, false, &AtomicBool::new(true)).err(),
        Some(Refused::Stopped)
    );
}

/// A copy never gets the right to run as somebody else, only the plain rights.
#[test]
fn setuid_and_setgid_are_dropped() {
    let m = Mac::new();
    let s = m.shop();
    fs::create_dir(s.join("d")).unwrap();
    fs::write(s.join("tool"), "x").unwrap();
    for (at, mode) in [("tool", 0o6755), ("d", 0o3775)] {
        fs::set_permissions(s.join(at), fs::Permissions::from_mode(mode)).unwrap();
        let has = fs::metadata(s.join(at)).unwrap().permissions().mode() & 0o7777;
        assert_eq!(has, mode, "the test's own file has the bits");
    }
    let got = entries(&m.look(&s).unwrap());
    let got: Vec<_> = got.iter().map(|(p, m, _)| (p.as_str(), *m)).collect();
    assert_eq!(got, [("d", 0o775), ("tool", 0o755)]);
}

/// The Mac finds a file under both forms of its name, Linux only under one: the one Git keeps. A link
/// to it has to name the same one.
#[test]
fn a_name_and_the_link_to_it_arrive_in_one_form() {
    let m = Mac::new();
    let s = m.shop();
    fs::write(s.join("u\u{308}.txt"), "x").unwrap();
    symlink("u\u{308}.txt", s.join("link")).unwrap();
    let got = entries(&m.look(&s).unwrap());
    let got: Vec<_> = got
        .iter()
        .map(|(p, _, to)| (p.as_str(), to.as_str()))
        .collect();
    assert_eq!(got, [("link", "ü.txt"), ("ü.txt", "")]);
}

/// A folder that `.gitignore` names, but in which Git tracks a file, belongs to the project. Without it
/// Git would show the file as deleted, and somebody would commit that.
#[test]
fn a_tracked_file_is_never_left_out() {
    let m = Mac::new();
    let s = m.shop();
    git(&s, &["init", "-q"]);
    for d in ["dist", "web/build", "node_modules"] {
        fs::create_dir_all(s.join(d)).unwrap();
        fs::write(s.join(d).join("x"), "1").unwrap();
    }
    fs::write(s.join(".gitignore"), "dist\nbuild\nnode_modules\n").unwrap();
    git(&s, &["add", ".gitignore"]);
    git(&s, &["add", "-f", "dist/x", "web/build/x"]);
    git(&s, &["commit", "-qm", "built"]);
    let p = m.look(&s).unwrap();
    let again: Vec<_> = p.list.again.iter().map(|a| a.path.as_str()).collect();
    assert_eq!(again, ["node_modules"]);
    let to = m.home.join("copy");
    write(&p, &to).unwrap();
    assert_eq!(git(&to, &["status", "--porcelain"]), "");
    // An index that can't be read tells nothing, so nothing is left out.
    fs::write(s.join(".git/index"), "DIRC\0\0\0\x04").unwrap();
    assert!(m.look(&s).unwrap().list.again.is_empty());
}

/// The question names a file that may hold a secret wherever it is, and an address with a password.
#[test]
fn what_may_be_secret_is_found_at_any_depth() {
    let m = Mac::new();
    let s = m.shop();
    fs::create_dir_all(s.join("apps/api")).unwrap();
    for f in [
        "apps/api/.env",
        "apps/api/.env.example",
        "apps/server.pem",
        "a",
    ] {
        fs::write(s.join(f), "x").unwrap();
    }
    assert_eq!(
        m.look(&s).unwrap().list.secrets,
        ["apps/api/.env", "apps/server.pem"]
    );
    git(&s, &["init", "-q"]);
    let secret = |url: &str| {
        let _ = Command::new("git")
            .current_dir(&s)
            .args(["remote", "remove", "o"])
            .output();
        git(&s, &["remote", "add", "o", url]);
        m.look(&s).unwrap().address_has_a_password
    };
    assert!(secret("https://made-up-token@github.com/o/p.git"));
    assert!(secret("https://me:made-up@example.com/o/p.git"));
    assert!(!secret("https://github.com/o/p.git"));
    assert!(!secret("git@github.com:o/p.git"));
    assert!(!secret("ssh://git@github.com/o/p.git"));
}

/// A repository that needs another one on this Mac would be broken in a Space.
#[test]
fn a_repository_that_borrows_is_refused() {
    let m = Mac::new();
    let s = m.shop();
    git(&s, &["init", "-q"]);
    fs::write(s.join("a"), "1").unwrap();
    git(&s, &["add", "."]);
    git(&s, &["commit", "-qm", "a"]);
    git(&s, &["clone", "-q", "--shared", ".", "../borrower"]);
    assert_eq!(
        m.look(&m.home.join("Code/borrower")).err(),
        Some(Refused::Borrows)
    );
}

/// Programs keep keys and settings in hidden folders of the home folder.
#[test]
fn hidden_folders_of_the_home_folder_are_refused() {
    let m = Mac::new();
    for d in [".aws", ".config/tool", ".kube"] {
        fs::create_dir_all(m.home.join(d)).unwrap();
        assert_eq!(m.look(&m.home.join(d)).err(), Some(Refused::Place), "{d}");
    }
    // One in a project's folder is another matter.
    fs::create_dir_all(m.shop().join(".github")).unwrap();
    assert!(m.look(&m.shop().join(".github")).is_ok());
}

/// The folder is in use between the question and the copy, and while it is copied: what is there then
/// comes, and what is gone is named.
#[test]
fn a_folder_in_use_is_copied_as_it_is_then() {
    let m = Mac::new();
    let s = m.shop();
    for f in ["a.log", "b", "c", "e"] {
        fs::write(s.join(f), "1").unwrap();
    }
    fs::create_dir(s.join("d")).unwrap();
    fs::write(s.join("d/in"), "1").unwrap();
    let p = m.look(&s).unwrap();
    fs::write(s.join("a.log"), "longer than before").unwrap();
    fs::write(s.join("new"), "1").unwrap();
    let to = m.home.join("copy");
    let left = write_with(&p, &to, &mut |path| {
        if path == "a.log" {
            // Saved anew, deleted, and swapped for a link: each after the folder was listed.
            fs::write(s.join("tmp"), "saved again").unwrap();
            fs::rename(s.join("tmp"), s.join("b")).unwrap();
            fs::remove_file(s.join("c")).unwrap();
            fs::rename(s.join("d"), s.join("old")).unwrap();
            symlink("/etc", s.join("d")).unwrap();
            fs::remove_file(s.join("e")).unwrap();
            symlink("/etc/passwd", s.join("e")).unwrap();
        }
    })
    .unwrap();
    assert_eq!(
        left,
        ["c", "d", "e"],
        "no link is followed, and d is named once"
    );
    let read = |f: &str| fs::read_to_string(to.join(f)).unwrap();
    assert_eq!(
        (read("a.log"), read("b"), read("new")),
        (
            "longer than before".into(),
            "saved again".into(),
            "1".into()
        )
    );
}

/// The yes covers a little more than was counted, and never a new file with a secret.
#[test]
fn a_yes_has_its_limits() {
    let look = |more: &dyn Fn(&Path)| {
        let m = Mac::new();
        fs::write(m.shop().join("a"), "1").unwrap();
        let p = m.look(&m.shop()).unwrap();
        more(&m.shop());
        write(&p, &m.home.join("copy")).err()
    };
    let files = |n: usize| {
        move |s: &Path| {
            for i in 0..n {
                fs::write(s.join(format!("n{i}")), "").unwrap();
            }
        }
    };
    let over = Some(Miss::Over(Refused::Changed));
    assert_eq!(look(&files(50)), None);
    assert_eq!(look(&files(51)), over);
    assert_eq!(
        look(&|s| fs::write(s.join("big"), vec![0; (16 << 20) + 1]).unwrap()),
        over
    );
    assert_eq!(look(&|s| fs::write(s.join(".env"), "K=1").unwrap()), over);
}

/// A repository fits together or is not copied: whatever changes in `.git` meanwhile begins the copy
/// again, also if a file keeps its size.
#[test]
fn git_at_work_begins_the_copy_again() {
    let changes: [fn(&Path); 4] = [
        |g| fs::write(g.join("refs/heads/new"), "x").unwrap(),
        |g| {
            let head = fs::read(g.join("HEAD")).unwrap();
            fs::write(g.join("tmp"), head).unwrap();
            fs::rename(g.join("tmp"), g.join("HEAD")).unwrap();
        },
        |g| fs::remove_file(g.join("description")).unwrap(),
        |g| fs::write(g.join("config"), "# longer than it was\n".repeat(20)).unwrap(),
    ];
    for (i, change) in changes.iter().enumerate() {
        let m = Mac::new();
        let s = m.shop();
        git(&s, &["init", "-q"]);
        fs::write(s.join("a"), "1").unwrap();
        let p = m.look(&s).unwrap();
        let mut once = Some(change);
        let end = write_with(&p, &m.home.join("copy"), &mut |path| {
            if path == ".git" {
                once.take().unwrap()(&s.join(".git"));
            }
        });
        assert_eq!(end, Err(Miss::Again(Refused::GitBusy)), "change {i}");
        // The next try finds it quiet.
        assert_eq!(
            write(&p, &m.home.join("copy 2")),
            Ok(Vec::new()),
            "change {i}"
        );
    }
}

/// One file that can't be read, as a container leaves them, doesn't stand in the way of the rest. In a
/// repository it does, and it is named.
#[test]
fn what_can_not_be_read_is_named() {
    let m = Mac::new();
    let s = m.shop();
    git(&s, &["init", "-q"]);
    let close =
        |f: &str, mode| fs::set_permissions(s.join(f), fs::Permissions::from_mode(mode)).unwrap();
    fs::write(s.join("root"), "1").unwrap();
    fs::create_dir(s.join("closed")).unwrap();
    close("root", 0);
    close("closed", 0);
    let p = m.look(&s).unwrap();
    assert_eq!(p.list.left_out, ["closed"]);
    assert_eq!(
        write(&p, &m.home.join("copy")),
        Ok(vec!["root".to_string()])
    );
    close(".git/HEAD", 0);
    let why = Refused::GitUnreadable(".git/HEAD".into());
    assert_eq!(write(&p, &m.home.join("copy 2")), Err(Miss::Over(why)));
    close("closed", 0o755);
}

/// Not a test of a rule: how long a project of 50,000 files and 1 GB takes on the Mac's side.
#[test]
#[ignore]
fn a_large_project_is_read_in_good_time() {
    let m = Mac::new();
    let s = m.shop();
    for d in 0..500 {
        let at = s.join(format!("d{d}"));
        fs::create_dir(&at).unwrap();
        for f in 0..100 {
            fs::write(at.join(format!("f{f}")), vec![(d ^ f) as u8; 21_000]).unwrap();
        }
    }
    let t = std::time::Instant::now();
    let p = m.look(&s).unwrap();
    println!(
        "counted {} entries, {} bytes in {:?}",
        p.list.entries(),
        p.list.bytes,
        t.elapsed()
    );
    let t = std::time::Instant::now();
    let go = AtomicBool::new(false);
    p.send(&p.list, &go, &mut |_, _, _, g| {
        if let Given::File { bytes, .. } = g {
            io::copy(bytes, &mut io::sink()).unwrap();
        }
        Ok(())
    })
    .unwrap();
    println!("read in {:?}", t.elapsed());
}
