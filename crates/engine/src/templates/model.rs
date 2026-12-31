// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what is stored about a template, what the screen is told of it, and what a build is
//! asked for.
//!
//! Where it fits:
//! - `store.rs` reads and writes [`State`] as a sealed record, `manage.rs` turns a [`Template`]
//!   into the screen's [`TemplateInfo`], and `prepare.rs` turns a [`BuildRequest`] into a build.
//! - Records from earlier versions of SealedOff must still be read, so a field that was added later
//!   has a default.

use super::{stock_color, stock_symbol};
use crate::look::{Color, Symbol};
use sealedoff_protocol::{InstalledApp, PackageChange};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One version of a template: an image, and what it was built from. It never changes once it is
/// built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    /// The image's file under `templates/images/`; `None` means the signed base itself.
    pub image: Option<String>,
    /// The hash of the image, by which versions are told apart.
    pub sha256: String,
    /// The signed base this version was built from.
    pub parent: String,
    /// The apps it holds; `None` until a builder has looked.
    pub apps: Option<Vec<InstalledApp>>,
    /// The packages it was built with.
    pub packages: Vec<String>,
    /// The kits it was built with.
    #[serde(default)]
    pub kits: Vec<String>,
    /// The languages its apps are translated into, besides English. `None` in an older record, or
    /// if the translations could not be fetched: the next build that goes online tries again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub languages: Option<Vec<String>>,
    /// When it was made (seconds since 1970).
    #[serde(default)]
    pub at: u64,
    /// The data that every Space started from it begins with. A build keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<crate::ready::Data>,
    /// The packages that the update which made this version changed, with their old and new
    /// versions (UP-17). Empty for any other build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<PackageChange>,
    /// Earlier versions, by hash, from which this one differs only in apps that were added or
    /// removed. A Space running on one of them is not on older apps (UP-27).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only_apps_since: Vec<String>,
    /// Whether a Space has started on it. *Undo* of a later update goes back to the last version
    /// for which this is so (UP-19). A version from an older record counts as started on.
    #[serde(default = "yes")]
    pub ran: bool,
    /// The kits' files and downloads it was built with, as one digest; `None` in an older record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit_files: Option<String>,
}

/// Returns what serde fills in for `ran` in an older record.
fn yes() -> bool {
    true
}

/// Why a template's apps are kept as they are (UP-19).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    /// The user undid an update.
    Undone,
    /// The user asked for the apps to stay as they are.
    Kept,
}

/// Since when, and why, a template is not updated by itself until the user says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hold {
    pub why: Why,
    /// Since when (seconds since 1970).
    pub at: u64,
}

/// An update that waits for the user's yes, because it would take away apps that are on in a Space
/// (UP-18). Nothing has changed yet. `apps` are the apps' ids, `names` what the screen calls them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asks {
    /// When the update asked (seconds since 1970).
    pub at: u64,
    pub apps: Vec<String>,
    pub names: Vec<String>,
}

/// The most package changes kept and shown for one update.
pub(crate) const MAX_CHANGES: usize = 1000;

/// The most earlier versions that [`Version::only_apps_since`] may list.
pub(crate) const MAX_APPS_SINCE: usize = 64;

/// What made the current version, for the screen ("Undo install"): apps added or removed, an
/// update, a reset to stock, or a first build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    Install,
    Remove,
    Update,
    Reset,
    Build,
    /// Set up and saved by the user, tools and data together.
    SetUp,
}

/// A failure for which the screen has words of its own. Any other is shown by its sentence alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailedCode {
    /// The disk had too little room, before the build or during it.
    DiskFull,
}

impl FailedCode {
    /// Returns the code for `why`, if the screen tells it apart.
    pub(crate) fn of(why: &crate::EngineError) -> Option<FailedCode> {
        matches!(why, crate::EngineError::DiskFull { .. }).then_some(FailedCode::DiskFull)
    }
}

/// A template as its record keeps it: a recipe, and the versions built from it. If the recipe and
/// the current version differ, a build is needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Template {
    pub id: String,
    /// A name the user gave; stock templates have none (the screen names them).
    pub name: Option<String>,
    /// Whether SealedOff brought it.
    pub stock: bool,
    /// The template it was duplicated from. Its Spaces move there if it is deleted.
    pub from: Option<String>,
    /// The packages it should hold. `current.packages` are those it holds now.
    pub recipe: Vec<String>,
    /// The kits it should hold, besides the recipe.
    #[serde(default)]
    pub kits: Vec<String>,
    /// The version its Spaces boot at their next start.
    pub current: Version,
    /// The version before the last change, for *Undo*.
    pub previous: Option<Version>,
    /// What made the current version, for the words of *Undo*.
    pub change: Option<Change>,
    /// When the last update (an upgrade or a rebuild) succeeded.
    pub updated_at: Option<u64>,
    /// When the last build failed, and why. Cleared by the next success.
    pub failed: Option<(u64, String)>,
    /// What kind of failure that was, when the screen tells it apart. Also `None` in an older
    /// record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_code: Option<FailedCode>,
    /// Its symbol, one of the Space symbols. `None` for a stock template, whose id decides it, and
    /// in an older record, which shows `spark`.
    #[serde(default)]
    pub symbol: Option<Symbol>,
    /// Its colour. `None` for a stock template, whose id decides it.
    #[serde(default)]
    pub color: Option<Color>,
    /// Set while the template is being set up. It is in no list of templates until it is saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<crate::ready::Draft>,
    /// Its data is not what was saved. No Space starts from it until it is set up again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lost: bool,
    /// Set when its apps are kept as they are, so that it is not updated by itself (UP-19).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Hold>,
    /// An update that waits for a yes, because apps that are on would go (UP-18).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<Asks>,
    /// The apps, by id, that the user said may go with the next update.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub may_go: Vec<String>,
}

impl Template {
    /// Returns when an update of it was last tried, whether or not that succeeded (seconds since
    /// 1970; 0: never).
    pub(crate) fn last_looked(&self) -> u64 {
        self.updated_at
            .max(self.failed.as_ref().map(|f| f.0))
            .unwrap_or(0)
    }

    /// Clears the last failure, because it is over.
    pub(crate) fn forget_failure(&mut self) {
        self.failed = None;
        self.failed_code = None;
    }

    /// Returns the symbol to show: the stock one, else its own, else `spark`.
    pub fn shown_symbol(&self) -> Symbol {
        if self.stock {
            if let Some(s) = stock_symbol(&self.id) {
                return s;
            }
        }
        self.symbol.unwrap_or(Symbol::Spark)
    }

    /// Returns the colour to show: the stock one, else its own, else graphite.
    pub fn shown_color(&self) -> Color {
        if self.stock {
            if let Some(c) = stock_color(&self.id) {
                return c;
            }
        }
        self.color.unwrap_or(Color::Graphite)
    }

    /// Checks whether a build is needed, because its version is not yet what its recipe and the
    /// signed base say. `signed` is the hash of the signed base.
    pub fn needs_build_now(&self, signed: &str) -> bool {
        self.current.parent != signed
            || self.current.apps.is_none()
            || sorted(&self.current.packages) != sorted(&self.recipe)
            || sorted(&self.current.kits) != sorted(&self.kits)
    }
}

/// Returns a hash as Advanced shows it: enough of it to tell two apart.
pub(crate) fn short_hash(sha256: &str) -> String {
    sha256.chars().take(12).collect()
}

/// Returns `v` sorted and without duplicates, so that two lists with the same contents are equal.
pub(crate) fn sorted(v: &[String]) -> Vec<String> {
    let mut v = v.to_vec();
    v.sort();
    v.dedup();
    v
}

/// The record of all templates, by id.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    /// Every template, by its id: stock ones, the user's, appliances' and drafts.
    pub templates: BTreeMap<String, Template>,
    /// When the repository's catalog was last fetched (seconds since 1970).
    pub catalog_at: Option<u64>,
}

/// What the screen shows about a template.
#[derive(Debug, Clone, Serialize)]
pub struct TemplateInfo {
    pub id: String,
    /// The name the user gave; `None` for a stock template, which the screen names.
    pub name: Option<String>,
    /// The symbol to show: a stock template's own, the user's choice, or spark.
    pub symbol: Symbol,
    /// The colour to show: a stock template's own, the user's choice, or graphite.
    pub color: Color,
    pub stock: bool,
    /// The template it was duplicated from.
    pub from: Option<String>,
    /// The installed apps; `None` until a builder has looked.
    pub apps: Option<Vec<InstalledApp>>,
    /// The packages it should hold.
    pub recipe: Vec<String>,
    /// The kits it holds.
    pub kits: Vec<String>,
    /// The packages without a window that the user added.
    pub tools: Vec<String>,
    /// Whether a build would change it: it was never built, the base is new, or its recipe changed.
    pub needs_build: bool,
    /// Whether a build of it is running or prepared.
    pub building: bool,
    /// When the last update succeeded, and below when and why the last build failed.
    pub updated_at: Option<u64>,
    pub failed: Option<(u64, String)>,
    /// The kind of failure, when the screen tells it apart.
    pub failed_code: Option<FailedCode>,
    /// Whether there is a previous version to go back to.
    pub can_undo: bool,
    /// What made the current version.
    pub change: Option<Change>,
    /// Whether it is a stock template whose apps were changed, so that it can be reset.
    pub changed_from_stock: bool,
    /// The short hash of the current version, and how many bytes its image takes (Advanced).
    pub version: String,
    pub bytes: u64,
    /// The name of the base it is built from.
    pub built_from: &'static str,
    /// Whether every Space started from it begins with a copy of its data. The next fields are the
    /// data's short hash and size (Advanced), whether the data was lost, and, for a template being
    /// set up, the template it will change.
    pub has_data: bool,
    pub data_version: Option<String>,
    pub data_bytes: u64,
    pub lost: bool,
    pub changes: Option<String>,
    /// When its apps last changed, and the packages the update changed (UP-17).
    pub changed_at: u64,
    pub updated: Vec<PackageChange>,
    /// Since when and why it is kept as it is (UP-19).
    pub held: Option<Hold>,
    /// The names of the apps that an update would take away, when one waits for the user's yes
    /// (UP-18).
    pub asks: Vec<String>,
}

/// What a build is to change in a template.
#[derive(Debug, Clone, Default)]
pub struct BuildRequest {
    /// Packages to install.
    pub add: Vec<String>,
    /// Packages to remove.
    pub remove: Vec<String>,
    /// Bring every package up to date (an update).
    pub upgrade: bool,
    /// Build the recipe again from the signed base (reset to stock).
    pub from_base: bool,
    /// Kits to add and to take out.
    pub add_kits: Vec<String>,
    pub remove_kits: Vec<String>,
    /// Fetch the translations its Spaces need, and fail without them. Every other build that goes
    /// online fetches them too, but succeeds without them.
    pub languages: bool,
    /// The apps, by id, that may go with this update because the user said yes (UP-18).
    pub without: Vec<String>,
}
