// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what the messages about apps and packages carry: the apps in an image, the repository's
//! catalog, the icons, and what a build changed.
//!
//! The lists come from a guest, so every field has a limit, and each type has an `ok` that checks
//! it.
//!
//! Where it fits:
//! - `crates/guest-agent` makes the lists in a builder (`catalog.rs`, `packages.rs`).
//! - `crates/engine/src/templates` asks for them and shows them in the app.
//! - `validate.rs` calls each `ok`.

use super::text::one_line;
use serde::{Deserialize, Serialize};

/// The longest app id, in bytes.
const MAX_APP_ID: usize = 128;

/// The steps of a builder's work that only its agent can follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// Fetching and checking the package index.
    Index,
    /// Downloading and installing (or removing) packages.
    Packages,
    /// Bringing every package up to date.
    Upgrade,
    /// Fetching the apps' translations.
    Languages,
}

/// The largest `total` that a `Progress` may have. The package manager counts bytes, and 1 TiB is
/// far more than any build needs.
pub const MAX_PROGRESS: u64 = 1 << 40;

/// The icon of an app as plain pixels: [`ICON_SIDE`] rows of as many pixels, each with red, green,
/// blue and opacity. The Mac never reads an image format that comes from a guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppIcon {
    pub id: String,
    pub rgba: Vec<u8>,
}

/// The side of an icon, in pixels.
pub const ICON_SIDE: usize = 64;
/// The size of an icon, in bytes.
pub const ICON_BYTES: usize = ICON_SIDE * ICON_SIDE * 4;
/// The most icons in one `Icons` message. Three stay within a frame.
pub const MAX_ICONS: usize = 3;

impl AppIcon {
    /// Returns whether it has the size of an icon and the id of an app that can exist.
    pub fn ok(&self) -> bool {
        app_id_ok(&self.id) && self.rgba.len() == ICON_BYTES
    }
}

/// An app in an image. `id` is the name of its `.desktop` file without the ending, and `package` is
/// the package that the file belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledApp {
    pub id: String,
    pub name: String,
    pub package: String,
}

/// An app that the repository offers, as its AppStream catalog describes it. `id` is the name of
/// its `.desktop` file without the ending, and `summary` is one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub package: String,
    pub categories: Vec<String>,
    /// Its name and summary in those of the [`CATALOG_LANGUAGES`] that the catalog has. For the
    /// others the English ones are shown.
    pub translated: Vec<Translated>,
}

/// The name and the summary of an app in one language. Each is there only when the catalog has it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Translated {
    pub lang: String,
    pub name: Option<String>,
    pub summary: Option<String>,
}

/// The languages of the app besides English, as the tables in `words/lang` name them.
pub const CATALOG_LANGUAGES: [&str; 11] = [
    "ar", "de", "es", "fr", "it", "ja", "ko", "nl", "pt-BR", "zh-Hans", "zh-Hant",
];
/// The most bytes that the entries of one `Catalog` may take when encoded. With every language in
/// it, the message still fits a frame.
pub const MAX_CATALOG_BYTES: usize = 48 * 1024;

/// The most entries in one message that carries a list. For `Catalog` [`MAX_CATALOG_BYTES`] holds
/// too.
pub const MAX_BATCH: usize = 100;
/// The longest name of an app, in bytes.
pub const MAX_APP_NAME: usize = 96;
/// The longest summary of an app, in bytes.
pub const MAX_SUMMARY: usize = 200;
/// The most packages in one `SystemChange`, added and removed together.
pub const MAX_PACKAGES: usize = 32;
/// The most categories of one app in the catalog.
const MAX_CATEGORIES: usize = 4;
/// The longest name of a category, in bytes.
const MAX_CATEGORY: usize = 32;
/// The longest name or version of a package, in bytes.
const MAX_PACKAGE: usize = 64;

/// A package of the repository that has no window: a command, a library, or what a library needs to
/// be built with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolEntry {
    /// The package.
    pub name: String,
    /// What it is, in one line of English. The repository has no translations of it.
    pub summary: String,
    /// The commands it brings, and other names it goes by. A search finds it by them.
    pub commands: Vec<String>,
}

/// The most commands and other names of one package that are kept. GNU's coreutils has over a hundred.
pub const MAX_TOOL_COMMANDS: usize = 200;

/// Returns whether `c` can be a command, or another name of a package: up to 48 letters, digits and
/// a few marks, not beginning with a dash.
pub fn tool_command_ok(c: &str) -> bool {
    (1..=48).contains(&c.len())
        && !c.starts_with('-')
        && c.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-[".contains(c))
}

impl ToolEntry {
    /// Returns whether every field is short, on one line and in its form.
    pub fn ok(&self) -> bool {
        package_ok(&self.name)
            && (self.summary.is_empty() || one_line(&self.summary, MAX_SUMMARY))
            && self.commands.len() <= MAX_TOOL_COMMANDS
            && self.commands.iter().all(|c| tool_command_ok(c))
    }

    /// Splits `entries` into the parts in which they are sent, each within [`MAX_BATCH`] and
    /// [`MAX_CATALOG_BYTES`].
    pub fn batches(entries: Vec<ToolEntry>) -> Vec<Vec<ToolEntry>> {
        in_batches(entries)
    }
}

/// Returns whether `id` can be the id of an app: letters, digits, `.`, `-` and `_`, not beginning
/// with a dot.
pub fn app_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_APP_ID
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
}

/// Returns whether `p` can be the name of an Alpine package: lower-case letters, digits, `.`, `_`,
/// `+` and `-`, beginning with a letter or digit. So it is never read as an option or a path.
pub fn package_ok(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= MAX_PACKAGE
        && p.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && p.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._+-".contains(c))
}

/// Returns whether `p` names a package to add: its name, or its name with the tag of a repository
/// (`claude-code@anthropic`). With a tag, only that package is taken from that repository.
pub fn package_spec_ok(p: &str) -> bool {
    match p.split_once('@') {
        None => package_ok(p),
        Some((name, tag)) => package_ok(name) && repo_tag_ok(tag),
    }
}

/// Returns whether `tag` can be the tag of a repository: up to 16 lower-case letters and digits.
pub fn repo_tag_ok(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 16
        && tag
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// A package that an update changed, with its version before and after. `old` is empty for a
/// package that is new, and `new` for one that was removed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PackageChange {
    pub name: String,
    pub old: String,
    pub new: String,
}

impl PackageChange {
    /// Returns whether it names a package, and its two versions are short, plain and different.
    pub fn ok(&self) -> bool {
        let word = |s: &str| s.len() <= MAX_PACKAGE && s.chars().all(|c| c.is_ascii_graphic());
        !self.name.is_empty()
            && word(&self.name)
            && word(&self.old)
            && word(&self.new)
            && self.old != self.new
    }
}

impl InstalledApp {
    /// Returns whether every field is short, on one line and in its form.
    pub fn ok(&self) -> bool {
        app_id_ok(&self.id) && one_line(&self.name, MAX_APP_NAME) && package_ok(&self.package)
    }
}

impl CatalogEntry {
    /// Returns whether every field is short, on one line and in its form, and no language comes
    /// twice.
    pub fn ok(&self) -> bool {
        app_id_ok(&self.id)
            && one_line(&self.name, MAX_APP_NAME)
            && (self.summary.is_empty() || one_line(&self.summary, MAX_SUMMARY))
            && package_ok(&self.package)
            && self.categories.len() <= MAX_CATEGORIES
            && self.categories.iter().all(|c| {
                one_line(c, MAX_CATEGORY)
                    && c.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
            && self.translated.len() <= CATALOG_LANGUAGES.len()
            && self.translated.iter().enumerate().all(|(i, t)| {
                CATALOG_LANGUAGES.contains(&t.lang.as_str())
                    && !self.translated[..i].iter().any(|o| o.lang == t.lang)
                    && t.name.as_deref().is_none_or(|n| one_line(n, MAX_APP_NAME))
                    && t.summary
                        .as_deref()
                        .is_none_or(|s| one_line(s, MAX_SUMMARY))
            })
    }

    /// Returns the name and the summary in `lang`. Each is in English when the catalog does not
    /// have it in that language.
    pub fn said_in(&self, lang: &str) -> (&str, &str) {
        let own = self.translated.iter().find(|t| t.lang == lang);
        (
            own.and_then(|t| t.name.as_deref()).unwrap_or(&self.name),
            own.and_then(|t| t.summary.as_deref())
                .unwrap_or(&self.summary),
        )
    }

    /// Splits `entries` into the parts in which they are sent, each within [`MAX_BATCH`] and
    /// [`MAX_CATALOG_BYTES`].
    pub fn batches(entries: Vec<CatalogEntry>) -> Vec<Vec<CatalogEntry>> {
        in_batches(entries)
    }
}

/// Splits `entries` into parts that each hold at most [`MAX_BATCH`] of them and take at most
/// [`MAX_CATALOG_BYTES`] when encoded.
fn in_batches<T: Serialize>(entries: Vec<T>) -> Vec<Vec<T>> {
    let mut out: Vec<Vec<T>> = Vec::new();
    let mut bytes = 0;
    for e in entries {
        let size = postcard::to_allocvec(&e).map_or(MAX_CATALOG_BYTES, |b| b.len());
        match out.last_mut() {
            Some(part) if part.len() < MAX_BATCH && bytes + size <= MAX_CATALOG_BYTES => {
                bytes += size;
                part.push(e);
            }
            _ => {
                bytes = size;
                out.push(vec![e]);
            }
        }
    }
    out
}
