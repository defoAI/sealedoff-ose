// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Names the paths and answers that several programs inside a Space share.
//!
//! The paths are on the disk of every template and every Space, so they are part of the format:
//! changing one would stop existing Spaces from working.
//!
//! Where it fits:
//! - Used by the agent (`crates/guest-agent`), Files (`crates/guest-files`) and the test window
//!   (`crates/guest-check`).

/// The home of the Space's user, where the Space's own disk is mounted.
pub const HOME: &str = "/home/user";

/// Where the home was before, which is root's usual home although the user was never root. It
/// leads to [`HOME`] in every Space, because the apps of Spaces made then have written it into
/// their files.
pub const OLD_HOME: &str = "/root";

/// The folders every home has, in the order of Files' sidebar. On disk they have these names in
/// every language.
pub const HOME_FOLDERS: [&str; 6] = [
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Videos",
    "Desktop",
];

/// The file that tells a Space's apps where the folders of [`HOME_FOLDERS`] are, below the home.
pub const USER_DIRS: &str = ".config/user-dirs.dirs";

/// Returns the text of [`USER_DIRS`]: one line for each folder, as the XDG user directories are
/// written.
pub fn user_dirs() -> String {
    HOME_FOLDERS
        .iter()
        .map(|f| {
            // Only the folder for downloads has a key that is not its name.
            let key = match *f {
                "Downloads" => "DOWNLOAD".to_string(),
                f => f.to_uppercase(),
            };
            format!("XDG_{key}_DIR=\"$HOME/{f}\"\n")
        })
        .collect()
}

/// Makes the folders of [`HOME_FOLDERS`] in `home` (mode 0755) when they are missing, and
/// [`USER_DIRS`] when there is none. A file or a link that has the name of one is left alone, and
/// so is a list of folders that is there already, which the user may have changed. What cannot be
/// made is skipped.
///
/// It follows a link that the user put in the home, so it is called with the user's rights.
pub fn furnish(home: &std::path::Path) {
    let folder = |path: &std::path::Path, mode: u32| {
        if std::fs::symlink_metadata(path).is_ok() {
            return;
        }
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, mode);
        #[cfg(not(unix))]
        let _ = mode;
        let _ = builder.create(path);
    };
    for name in HOME_FOLDERS {
        folder(&home.join(name), 0o755);
    }
    let list = home.join(USER_DIRS);
    if std::fs::symlink_metadata(&list).is_err() {
        if let Some(config) = list.parent() {
            folder(config, 0o700);
        }
        let _ = std::fs::write(&list, user_dirs());
    }
}

/// The agent's program. Apps start it too, as the Space's user, to open a file or link elsewhere or
/// to send a file.
pub const AGENT: &str = "/sbin/sealedoff-agent";

/// What `sealedoff-agent send` prints when it refuses a selection of more than
/// [`crate::MAX_SEND_ENTRIES`] files and folders. When the send was offered, it prints how many
/// things were left out, as a number.
pub const TOO_MANY: &str = "too-many";
/// What `sealedoff-agent send` prints when nothing in the selection can be sent, because it holds
/// only links or files that can't be read.
pub const NOTHING_TO_SEND: &str = "nothing-to-send";

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder in the system's temporary folder, deleted when the test ends.
    struct Home(std::path::PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("sealedoff-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Home(p)
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The list names every folder of the home, by the keys that apps look for.
    #[test]
    fn the_list_names_every_folder() {
        let list = user_dirs();
        assert_eq!(list.lines().count(), HOME_FOLDERS.len());
        for line in [
            "XDG_DOCUMENTS_DIR=\"$HOME/Documents\"",
            "XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"",
            "XDG_PICTURES_DIR=\"$HOME/Pictures\"",
            "XDG_MUSIC_DIR=\"$HOME/Music\"",
            "XDG_VIDEOS_DIR=\"$HOME/Videos\"",
            "XDG_DESKTOP_DIR=\"$HOME/Desktop\"",
        ] {
            assert!(list.lines().any(|l| l == line), "{line}");
        }
    }

    /// An empty home gets its folders and the list. What the user put there stays as it is: a file
    /// with a folder's name, and a list of their own.
    #[test]
    fn a_home_is_furnished_once() {
        let d = Home::new("furnish");
        std::fs::write(d.0.join("Pictures"), b"a file").unwrap();
        furnish(&d.0);
        for f in HOME_FOLDERS.iter().filter(|f| **f != "Pictures") {
            assert!(d.0.join(f).is_dir(), "{f}");
        }
        assert!(d.0.join("Pictures").is_file());
        let list = d.0.join(USER_DIRS);
        assert_eq!(std::fs::read_to_string(&list).unwrap(), user_dirs());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &str| std::fs::metadata(d.0.join(p)).unwrap().permissions().mode();
            assert_eq!(mode("Documents") & 0o022, 0, "not group/world writable");
            assert_eq!(mode(".config") & 0o077, 0, "the user's alone");
        }
        std::fs::write(&list, "XDG_MUSIC_DIR=\"$HOME/Songs\"\n").unwrap();
        std::fs::remove_dir(d.0.join("Music")).unwrap();
        furnish(&d.0);
        assert!(d.0.join("Music").is_dir());
        assert!(std::fs::read_to_string(&list).unwrap().contains("Songs"));
    }
}
