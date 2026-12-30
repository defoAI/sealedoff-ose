// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What the engine and the gate say to each other about one connection of a Space.
//!
//! Where it fits:
//! - The engine sends a [`Job`] with the two connections, and gets an [`Answer`] when they are done.
//! - Both sides check what they get by its type: a [`Repo`] can't hold a name that is none.

use crate::commands::Change;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The longest name of an owner or a project that GitHub gives.
const MAX_NAME: usize = 100;
/// The longest key that is taken. GitHub's are under 100 characters today, and may become longer.
const MAX_KEY: usize = 1024;

/// A project on GitHub: its owner and its name, as GitHub spells them. Both have only letters, digits,
/// `-`, `_` and `.`, and neither is `.` or `..`, so they can be put into an address as they are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "(String, String)", into = "(String, String)")]
pub struct Repo {
    owner: String,
    name: String,
}

impl Repo {
    /// Makes the project `owner/name`, or returns `None` if one of them can't be a name on GitHub.
    pub fn new(owner: &str, name: &str) -> Option<Self> {
        let name = name.strip_suffix(".git").unwrap_or(name);
        let right = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
        let plain = |s: &str| {
            (1..=MAX_NAME).contains(&s.len()) && s.bytes().all(right) && s != "." && s != ".."
        };
        (plain(owner) && plain(name)).then(|| Self {
            owner: owner.into(),
            name: name.into(),
        })
    }

    /// Returns `/owner/name.git`, the path at which GitHub has it.
    pub fn path(&self) -> String {
        format!("/{}/{}.git", self.owner, self.name)
    }

    /// Returns the part of `path` after this project, if it is one of this project. GitHub doesn't
    /// tell capitals apart, and Git leaves `.git` out as the person typed it.
    pub(crate) fn rest<'a>(&self, path: &'a str) -> Option<&'a str> {
        let mut parts = path.strip_prefix('/')?.splitn(3, '/');
        let (owner, name, rest) = (parts.next()?, parts.next()?, parts.next()?);
        let name = name.strip_suffix(".git").unwrap_or(name);
        let same = owner.eq_ignore_ascii_case(&self.owner) && name.eq_ignore_ascii_case(&self.name);
        same.then_some(rest)
    }
}

impl TryFrom<(String, String)> for Repo {
    type Error = &'static str;
    fn try_from((owner, name): (String, String)) -> Result<Self, Self::Error> {
        Self::new(&owner, &name).ok_or("no project of GitHub's")
    }
}

impl From<Repo> for (String, String) {
    fn from(r: Repo) -> Self {
        (r.owner, r.name)
    }
}

/// A key to GitHub. It has only visible ASCII characters, so it can't begin a new line in a request. It
/// is wiped from memory when it is dropped, and never printed.
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "Zeroizing<String>", into = "Zeroizing<String>")]
pub struct Key(Zeroizing<String>);

impl Key {
    /// Returns the key as it goes into a request: as a password, for a user name that GitHub ignores.
    pub(crate) fn header(&self) -> Zeroizing<String> {
        use base64::Engine;
        let both = Zeroizing::new(format!("x-access-token:{}", *self.0));
        Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(both.as_bytes()))
    }
}

impl TryFrom<Zeroizing<String>> for Key {
    type Error = &'static str;
    fn try_from(k: Zeroizing<String>) -> Result<Self, Self::Error> {
        let fits = (1..=MAX_KEY).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_graphic());
        fits.then_some(Self(k)).ok_or("no key")
    }
}

impl From<Key> for Zeroizing<String> {
    fn from(k: Key) -> Self {
        k.0
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(…)")
    }
}

/// What to do with one connection of a Space.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    /// The only project that may be asked for.
    pub repo: Repo,
    pub key: Key,
}

/// How a connection ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    /// GitHub answered. For a push, these are the branches and tags that it says it changed.
    Done(Vec<Change>),
    /// GitHub didn't take the key: the engine renews it, or asks the user to sign in again.
    KeyRefused,
    /// GitHub took the key, but doesn't let it do this, or doesn't have the project.
    NotAllowed,
    /// The Space asked for something that isn't let through.
    Refused(Why),
    /// A connection broke, or GitHub answered with something that isn't let through.
    Broken,
}

/// Why a request of a Space was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    /// It is no request that Git makes.
    NotGit,
    /// It is for another project.
    AnotherProject,
    /// It would delete a branch or a tag.
    Deletes,
    /// It would change something that is neither a branch nor a tag.
    NoBranch,
    /// It has more, or is longer, than is let through.
    TooMuch,
}

impl Why {
    /// Returns what Git shows the user in the Space.
    pub fn says(self) -> &'static str {
        match self {
            Why::NotGit => "SealedOff lets only Git through here.",
            Why::AnotherProject => "This Space may only reach its own project.",
            Why::Deletes => {
                "SealedOff doesn't delete branches or tags from a Space. Do it on GitHub."
            }
            Why::NoBranch => "SealedOff lets only branches and tags be pushed.",
            Why::TooMuch => "That is more than SealedOff lets through at once.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_two_plain_names() {
        let r = Repo::new("defoAI", "my.app.git").unwrap();
        assert_eq!(r.path(), "/defoAI/my.app.git");
        assert!(Repo::new("a", ".github").is_some());
        for (o, n) in [
            ("", "b"),
            ("a", ""),
            ("a", ".git"),
            ("..", "b"),
            ("a", ".."),
            ("a", "."),
            ("a/b", "c"),
            ("a", "b/c"),
            ("a", "b%2f"),
            ("a", "b?c"),
            ("a", "b c"),
            ("a", "b\r\nX: y"),
            ("ä", "b"),
            ("a@b", "c"),
        ] {
            assert!(Repo::new(o, n).is_none(), "{o:?} {n:?}");
        }
        assert!(Repo::new("a", &"x".repeat(MAX_NAME + 1)).is_none());
        assert!(
            serde_json::from_str::<Repo>(r#"["a","../b"]"#).is_err(),
            "checked when it is read too"
        );
    }

    #[test]
    fn only_this_projects_path_has_a_rest() {
        let r = Repo::new("Owner", "App").unwrap();
        for path in ["/Owner/App.git/x/y", "/owner/app/x/y"] {
            assert_eq!(r.rest(path), Some("x/y"), "{path}");
        }
        for path in [
            "/Owner/App2/x",
            "/Owner/App.git.git/x",
            "/Other/App/x",
            "//Owner/App/x",
            "/Owner//App/x",
            "/Owner/./App/x",
            "/x/../Owner/App/x",
            "/Owner/%41pp/x",
            "Owner/App/x",
            "/Owner/App",
        ] {
            assert_eq!(r.rest(path), None, "{path}");
        }
    }

    #[test]
    fn a_key_is_never_printed_and_fits_on_one_line() {
        let key = |k: &str| Key::try_from(Zeroizing::new(k.to_string()));
        assert_eq!(format!("{:?}", key("ghu_secret").unwrap()), "Key(…)");
        for bad in ["", "a b", "a\r\nb", "a\0", "ä"] {
            assert!(key(bad).is_err(), "{bad:?}");
        }
        let long = "x".repeat(MAX_KEY + 1);
        assert!(serde_json::from_value::<Key>(long.into()).is_err());
    }
}
