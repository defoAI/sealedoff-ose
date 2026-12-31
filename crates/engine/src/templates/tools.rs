// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Finds and adds packages that have no window: commands, libraries, and what is needed to build with
//! a library.
//!
//! A tool belongs to a template and not to a Space: there is no switch for it, and every Space on the
//! template has it. So the user is told which other Spaces get it, and can give this one a template of
//! its own instead. It is installed by the builder, as an app is, and nothing in a Space becomes root
//! for it.
//!
//! In a job a tool is named `package:<name>`, where an app has its id.
//!
//! Where it fits:
//! - The list comes with the catalog (`catalog.rs`). It holds about fifteen thousand packages, so the
//!   screen gets what a search finds and never the whole.
//! - `crates/host/src/engine/tools.rs` has the commands, and `jobs/plan.rs` plans the build.

use super::{Template, BASE, STOCK};
use crate::{EngineError, SpaceManager};
use sealedoff_protocol::{package_ok, ToolEntry, MAX_PACKAGES};
use std::fs;
use std::path::PathBuf;

/// What stands before a package's name where an app's id could be.
pub const TOOL: &str = "package:";
/// The most packages the list may hold (Alpine v3.24 had about 27,000 on 2026-12-30, parts of others
/// included).
pub(crate) const MAX_TOOLS: usize = 60_000;
/// The most tools a search returns.
const MAX_FOUND: usize = 40;

/// Returns the package that `id` names, if it names a tool.
pub fn tool_of(id: &str) -> Option<&str> {
    id.strip_prefix(TOOL).filter(|p| package_ok(p))
}

/// Returns how well `t` answers `word`: 0 is best. `None` when it does not at all.
fn answers(t: &ToolEntry, word: &str) -> Option<u32> {
    let names = || std::iter::once(&t.name).chain(&t.commands);
    if t.name == word {
        Some(0)
    } else if t.commands.iter().any(|c| c.eq_ignore_ascii_case(word)) {
        Some(1)
    } else if names().any(|n| n.to_lowercase().starts_with(word)) {
        Some(2)
    } else if names().any(|n| n.to_lowercase().contains(word)) {
        Some(3)
    } else if t.summary.to_lowercase().contains(word) {
        Some(4)
    } else {
        None
    }
}

/// Returns the tools in `all` that answer `query`, the best first.
///
/// With one word these are the tools that have it. With several, a tool has to have each of them, or
/// be named by one of them exactly: an assistant's list of packages can be pasted as it is.
fn found(all: &[ToolEntry], query: &str) -> Vec<ToolEntry> {
    let words: Vec<String> = query
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .take(MAX_PACKAGES)
        .map(str::to_lowercase)
        .collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(u32, &ToolEntry)> = all
        .iter()
        .filter_map(|t| {
            let each: Vec<Option<u32>> = words.iter().map(|w| answers(t, w)).collect();
            if each.contains(&Some(0)) {
                return Some((0, t));
            }
            let sum = each.into_iter().sum::<Option<u32>>()?;
            Some((sum, t))
        })
        .collect();
    hits.sort_by(|a, b| (a.0, a.1.name.len(), &a.1.name).cmp(&(b.0, b.1.name.len(), &b.1.name)));
    hits.truncate(MAX_FOUND);
    hits.into_iter().map(|(_, t)| t.clone()).collect()
}

impl Template {
    /// Returns the tools the user added to it: the packages of its recipe that hold no app, and are
    /// not part of a stock template.
    pub fn tools(&self) -> Vec<String> {
        let apps = self.current.apps.as_deref().unwrap_or_default();
        self.recipe
            .iter()
            .filter(|p| !apps.iter().any(|a| a.package == **p))
            .filter(|p| !STOCK.iter().any(|s| s.packages.contains(&p.as_str())))
            .cloned()
            .collect()
    }
}

impl SpaceManager {
    /// Returns the file that holds the list of packages without a window.
    fn tools_file(&self) -> PathBuf {
        self.templates_dir().join(format!("tools-{BASE}.json"))
    }

    /// Stores the list as it was fetched with the catalog. Packages that hold an app of the catalog are
    /// left out, since they are found as that app.
    pub(super) fn store_tools(&self, mut tools: Vec<ToolEntry>) -> Result<(), EngineError> {
        let apps: std::collections::HashSet<String> =
            self.catalog().into_iter().map(|e| e.package).collect();
        tools.retain(|t| t.ok() && !apps.contains(&t.name));
        let tmp = self.templates_dir().join("tools.json.tmp");
        fs::write(&tmp, serde_json::to_vec(&tools)?)?;
        fs::rename(tmp, self.tools_file())?;
        Ok(())
    }

    /// Returns whether there is a list yet. An earlier version of SealedOff fetched none.
    pub(super) fn has_tools(&self) -> bool {
        self.tools_file().exists()
    }

    /// Returns the tools that answer `query`, the best first.
    pub fn find_tools(&self, query: &str) -> Vec<ToolEntry> {
        let all: Vec<ToolEntry> = fs::read(self.tools_file())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        found(&all, query)
    }

    /// Returns the tools in the template of Space `space`, sorted.
    pub fn tools_of(&self, space: &str) -> Vec<String> {
        let template = self.space(space).and_then(|r| r.template.as_deref());
        let mut tools = template
            .and_then(|t| self.template(t).ok())
            .map(Template::tools)
            .unwrap_or_default();
        tools.sort();
        tools
    }

    /// Prepares Space `space` to get tools, and returns the template to build. With `only_here` it gets
    /// a template of its own first, unless no other Space shares the one it has.
    pub fn prepare_tools(&mut self, space: &str, only_here: bool) -> Result<String, EngineError> {
        let r = self.record(space)?.clone();
        if r.is_mac() {
            return Err(EngineError::MacOnly(r.name));
        }
        let template = r
            .template
            .clone()
            .ok_or_else(|| EngineError::Legacy(r.name.clone()))?;
        let shared = self
            .spaces
            .values()
            .any(|o| o.id != r.id && o.template.as_deref() == Some(template.as_str()));
        if !only_here || !shared {
            return Ok(template);
        }
        let name = sealedoff_words::Words::load().t("name.tools", &[("name", &r.name)]);
        let name = self.free_template_name(&sealedoff_words::plain(&name));
        let own = self.duplicate_tools(&template, &name)?;
        self.set_space_template(space, &own)?;
        Ok(own)
    }

    /// Returns whether a build that changed a template's packages from `was` to `is` changed only packages
    /// that hold an app, before it or after it. A running Space misses a tool until it starts again, and
    /// has to say so.
    pub(super) fn only_apps(
        before: &[sealedoff_protocol::InstalledApp],
        after: &[sealedoff_protocol::InstalledApp],
        was: &[String],
        is: &[String],
    ) -> bool {
        let changed = was
            .iter()
            .filter(|p| !is.contains(p))
            .chain(is.iter().filter(|p| !was.contains(p)));
        changed
            .into_iter()
            .all(|p| before.iter().chain(after).any(|a| a.package == *p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use crate::templates::{BuildRequest, Change};
    use crate::testkit::{app, built, manager};

    fn tool(name: &str, summary: &str, commands: &[&str]) -> ToolEntry {
        ToolEntry {
            name: name.into(),
            summary: summary.into(),
            commands: commands.iter().map(|c| c.to_string()).collect(),
        }
    }

    #[test]
    fn a_tool_is_found_by_its_name_its_command_and_a_pasted_list() {
        let all = [
            tool("ffmpeg-libs", "Libraries for ffmpeg", &[]),
            tool("ffmpeg", "Record and convert video", &["ffprobe"]),
            tool("postgresql18-client", "PostgreSQL client", &["psql"]),
            tool("libpq-dev", "PostgreSQL headers", &["pg_config"]),
        ];
        let names =
            |q: &str| -> Vec<String> { found(&all, q).into_iter().map(|t| t.name).collect() };
        assert_eq!(names("ffmpeg"), ["ffmpeg", "ffmpeg-libs"]);
        assert_eq!(names("psql"), ["postgresql18-client"]);
        assert_eq!(names("libpq-dev, ffmpeg"), ["ffmpeg", "libpq-dev"]);
        assert_eq!(names("convert video"), ["ffmpeg"]);
        assert!(names("  ").is_empty() && names("nothing-like-it").is_empty());
    }

    /// A tool reaches every Space on the template, or only one that then has a template of its own. It
    /// stays when the apps of a Space are saved as a template, and a running Space says that it has to
    /// start again.
    #[test]
    fn a_tool_goes_into_a_shared_template_or_one_of_its_own_and_stays() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let firefox = || vec![app("firefox", "firefox")];
        m.prepare_build("browser", BuildRequest::default()).unwrap();
        let b = built(&m, "browser", 1, &["firefox"], firefox(), Change::Build);
        m.commit_build(b).unwrap();
        let a = m.create_on(Kind::Work, Some("A"), "browser").unwrap().id;
        let b = m.create_on(Kind::Work, Some("B"), "browser").unwrap().id;
        assert_eq!(m.prepare_tools(&a, false).unwrap(), "browser");
        let own = m.prepare_tools(&a, true).unwrap();
        assert_ne!(own, "browser");
        assert_eq!(m.prepare_tools(&a, true).unwrap(), own, "it is alone there");

        m.start(&a).unwrap();
        m.start(&b).unwrap();
        let id = format!("{TOOL}ffmpeg");
        assert_eq!(m.package_of(&own, &id).as_deref(), Some("ffmpeg"));
        let add = BuildRequest {
            add: vec!["ffmpeg".into()],
            ..Default::default()
        };
        m.prepare_build(&own, add).unwrap();
        let all = ["firefox", "ffmpeg"];
        let done = built(&m, &own, 2, &all, firefox(), Change::Install);
        m.commit_build(done).unwrap();
        assert_eq!(m.tools_of(&a), ["ffmpeg"]);
        assert!(m.tools_of(&b).is_empty());
        assert!(m.is_behind(&a) && !m.is_behind(&b));
        let (_, removed) = m.save_space_apps(&a, "Mine").unwrap();
        assert!(removed.is_empty(), "{removed:?}");
    }
}
