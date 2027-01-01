// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Files, the file manager app in every Space: everything but its connection to Wayland.
//!
//! Files shows the home of the Space's user (`/home/user`, shown as "Home") in one window: a menu bar
//! with **File**, a toolbar (Back, Up and the path as a breadcrumb), a sidebar of places, the list,
//! and a status bar. It draws every pixel itself, without a toolkit, so its menus are drawn inside
//! the window too. Nothing in this library needs Wayland, so its tests run on any computer.
//!
//! How it works:
//! 1. The program's `shell.rs` receives an event from the compositor and hands it to [`app`].
//! 2. [`app`] changes its state. Where a command has to run, it leaves an [`app::Effect`] for the
//!    shell.
//! 3. When something changed, the shell has [`view`] paint the whole window again.
//!
//! Where it fits:
//! - `main.rs` and `shell.rs` are the program around this library; `keymap.rs` belongs to them.
//! - Files asks the agent (`crates/guest-agent`) to open a file with its app, and to send files to
//!   another Space or to the Mac.
//!
//! The files of the library:
//! - [`app`]: the window's state, and what each key, click and tick does to it.
//! - [`canvas`]: draws shapes into the window's pixels.
//! - [`commands`]: the agent's command lines that Files runs.
//! - [`human`]: writes when a file was last changed.
//! - [`language`]: the Space's language and region, and the order of names in it.
//! - [`layout`]: where each part of the window is, and which part a point lies in.
//! - [`listing`]: reads and sorts a folder's entries.
//! - [`menu`]: the right-click menu and the File menu.
//! - [`names`]: a file's name as it is shown, and as it is searched for.
//! - [`selection`]: which rows are selected.
//! - [`text`]: lays out, measures, cuts and draws text in every script.
//! - [`view`]: paints the window.
//! - [`words`]: every text that Files shows.

pub mod app;
pub mod canvas;
pub mod commands;
pub mod human;
pub mod language;
pub mod layout;
pub mod listing;
pub mod menu;
pub mod names;
pub mod selection;
pub mod text;
pub mod view;
pub mod words;

/// The home of the Space's user, which is the top folder of Files. Files compares paths, not where
/// they lead: a folder of the home that is really a link is opened wherever it leads. Files runs as
/// the Space's user, so it reaches nothing that the user could not.
pub use sealedoff_protocol::guest::HOME;

/// The folders that every home has, in the sidebar's order.
pub use sealedoff_protocol::guest::HOME_FOLDERS as STANDARD_FOLDERS;

/// The folder where files sent from other Spaces arrive. The sidebar shows it only when it exists.
/// On disk it has this name in every language; [`words::home_folder`] gives the name to show.
pub use sealedoff_protocol::INCOMING as FROM_OTHER_SPACES;

/// Makes the standard folders in `home` when they are missing. The agent does so before the first
/// app of a run starts; Files does it again when it opens, for a folder that was deleted since.
pub use sealedoff_protocol::guest::furnish as ensure_home_folders;

/// Returns `path` as a path below the home. A path below the home's old place, which still leads
/// there, is one that an app of an older Space may name; Files compares paths as text, so it has to
/// be told that the two are one place.
pub fn in_home(path: std::path::PathBuf) -> std::path::PathBuf {
    match path.strip_prefix(sealedoff_protocol::guest::OLD_HOME) {
        Ok(rest) => std::path::Path::new(HOME).join(rest),
        Err(_) => path,
    }
}

/// Where Files opens, from its command line.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Start {
    /// `--at <absolute folder>`: the folder to open. One outside the home is ignored.
    pub at: Option<std::path::PathBuf>,
    /// `--select <name>`: the entry to select in it.
    pub select: Option<std::ffi::OsString>,
}

/// Reads the arguments, without the program's name. Fails on an unknown argument, a missing value
/// and a relative folder.
pub fn parse_args<I: IntoIterator<Item = std::ffi::OsString>>(args: I) -> Result<Start, String> {
    let mut start = Start::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--at") => {
                let v = it.next().ok_or("--at needs a folder")?;
                let p = std::path::PathBuf::from(v);
                if !p.is_absolute() {
                    return Err("--at needs an absolute path".into());
                }
                start.at = Some(p);
            }
            Some("--select") => {
                let v = it.next().ok_or("--select needs a name")?;
                start.select = Some(v);
            }
            _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
        }
    }
    Ok(start)
}

#[cfg(test)]
pub(crate) mod testdir {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A new, empty folder for one test, in the system's temporary folder. Dropping it deletes the
    /// folder.
    pub struct TestDir(pub PathBuf);

    impl TestDir {
        /// Makes the folder. Its name holds the process id and a counter, so tests that run at once
        /// do not share one.
        pub fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let p = std::env::temp_dir().join(format!(
                "sealedoff-files-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TestDir(p)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    /// A missing folder is made, and a file that has its name is not replaced.
    #[test]
    fn standard_folders_are_made_once() {
        let d = testdir::TestDir::new();
        std::fs::write(d.path().join("Pictures"), b"a file").unwrap();
        ensure_home_folders(d.path());
        assert!(d.path().join("Documents").is_dir());
        assert!(d.path().join("Downloads").is_dir());
        assert!(d.path().join("Desktop").is_dir());
        assert!(d.path().join("Pictures").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.path().join("Documents"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o022, 0, "not group/world writable");
        }
        ensure_home_folders(d.path());
    }

    /// A path below the home's old place is the same place below the home; any other is unchanged.
    #[test]
    fn the_old_home_is_the_home() {
        let p = |s: &str| in_home(s.into());
        assert_eq!(
            p("/root/Documents/a b"),
            std::path::Path::new("/home/user/Documents/a b")
        );
        assert_eq!(p("/root"), std::path::Path::new("/home/user"));
        assert_eq!(p("/home/user/x"), std::path::Path::new("/home/user/x"));
        assert_eq!(p("/rooted/x"), std::path::Path::new("/rooted/x"));
    }

    /// Both arguments are read, and a wrong command line is refused.
    #[test]
    fn arguments() {
        let a = |v: &[&str]| parse_args(v.iter().map(OsString::from));
        assert_eq!(a(&[]).unwrap(), Start::default());
        let s = a(&["--at", "/home/user/Documents", "--select", "a b.pdf"]).unwrap();
        assert_eq!(
            s.at.as_deref(),
            Some(std::path::Path::new("/home/user/Documents"))
        );
        assert_eq!(s.select, Some(OsString::from("a b.pdf")));
        assert!(a(&["--at", "Documents"]).is_err());
        assert!(a(&["--at"]).is_err());
        assert!(a(&["--select"]).is_err());
        assert!(a(&["--what"]).is_err());
    }
}
