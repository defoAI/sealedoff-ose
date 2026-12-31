// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Does what the user does with templates: names, duplicates, undoes and deletes them, and moves
//! Spaces between them.
//!
//! Versions and data never change once they are made. So a duplicate only points at the same files,
//! and *Undo* only makes the previous version the current one; both are instant. Every change is
//! saved before it counts, or everything stays as it was.
//!
//! Where it fits:
//! - Called by the app for the Templates screen (`crates/host/src/engine/templates.rs`), and by
//!   the CLI. `data.rs` and `spacefile.rs` make their templates with
//!   [`SpaceManager::copy_of_template`].
//! - Changes to what is in a template go through a build: `prepare.rs`, `build.rs`, `commit.rs`.

use super::{
    is_appliance_template, is_dev_app, short_hash, sorted, stock, Change, Hold, Template,
    TemplateInfo, Why, BASE, STOCK,
};
use crate::look::{Color, Symbol};
use crate::{slug, EngineError, SpaceManager};
use sealedoff_protocol::InstalledApp;
use sealedoff_storage::SECTOR;
use std::collections::BTreeSet;

/// The most templates there may be on one Mac.
const MAX_TEMPLATES: usize = 64;

impl SpaceManager {
    /// Returns template `id`, which may also be a draft or an appliance's. Fails if there is none.
    pub fn template(&self, id: &str) -> Result<&Template, EngineError> {
        self.templates
            .templates
            .get(id)
            .ok_or_else(|| EngineError::NoSuchTemplate(id.into()))
    }

    /// Returns template `id` to be changed. The caller saves the change.
    pub(crate) fn template_mut(&mut self, id: &str) -> Result<&mut Template, EngineError> {
        self.templates
            .templates
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchTemplate(id.into()))
    }

    /// Returns the hash of the version that a Space starting now would get.
    pub(crate) fn template_version(&self, id: &str) -> Option<String> {
        self.template(id).ok().map(|t| t.current.sha256.clone())
    }

    /// Checks whether Space `id` runs an older version of its template than the current one, which
    /// it would get by starting again. It does not count as behind when only apps were added or
    /// removed since (UP-27), because another Space's new app does not concern it.
    pub fn is_behind(&self, id: &str) -> bool {
        let Some(booted) = self.running.get(id).and_then(|r| r.booted.as_ref()) else {
            return false;
        };
        self.space(id)
            .and_then(|r| r.template.as_deref())
            .and_then(|t| self.template(t).ok())
            .is_some_and(|t| {
                t.current.sha256 != *booted && !t.current.only_apps_since.contains(booted)
            })
    }

    /// Returns the apps installed in a template's current version. The list is empty while they are
    /// not known.
    pub fn template_apps(&self, id: &str) -> Vec<InstalledApp> {
        self.template(id)
            .ok()
            .and_then(|t| t.current.apps.clone())
            .unwrap_or_default()
    }

    /// Returns the name of `app` in Space `id`, as its template gives it.
    pub fn app_name(&self, id: &str, app: &str) -> Option<String> {
        let template = self.space(id)?.template.clone()?;
        self.template_apps(&template)
            .into_iter()
            .find(|a| a.id == app)
            .map(|a| a.name)
    }

    /// Checks whether `app` is installed in template `id` now. Development apps always count as
    /// installed.
    pub fn installed(&self, id: &str, app: &str) -> bool {
        is_dev_app(app) || self.template_apps(id).iter().any(|a| a.id == app)
    }

    /// Returns the templates for the screen: stock ones first in their own order, then the user's
    /// by name.
    pub fn templates(&self) -> Vec<TemplateInfo> {
        let mut list = self.template_infos(false);
        list.retain(|t| !self.is_draft(&t.id));
        list
    }

    /// Returns the templates being set up.
    pub fn drafts(&self) -> Vec<TemplateInfo> {
        let mut list = self.template_infos(false);
        list.retain(|t| self.is_draft(&t.id));
        list
    }

    /// Checks whether template `id` is being set up.
    pub fn is_draft(&self, id: &str) -> bool {
        self.template(id).is_ok_and(|t| t.draft.is_some())
    }

    /// Returns the appliances' templates (such as the Tor and VPN gateways). The Templates screen
    /// leaves them out, but a Space that connects through one waits for its build.
    pub fn appliance_templates(&self) -> Vec<TemplateInfo> {
        let mut list = self.template_infos(true);
        list.retain(|t| is_appliance_template(&t.id));
        list
    }

    /// Returns the templates as the screen shows them, drafts too, with or without the appliances'.
    pub(crate) fn template_infos(&self, appliances: bool) -> Vec<TemplateInfo> {
        // Appliances' templates are left out unless they were asked for.
        let signed = self.signed();
        let mut list: Vec<&Template> = self
            .templates
            .templates
            .values()
            .filter(|t| appliances || !is_appliance_template(&t.id))
            .collect();
        // Stock templates come first, in their own order, then the others by name.
        list.sort_by_key(|t| {
            (
                STOCK
                    .iter()
                    .position(|s| s.id == t.id)
                    .unwrap_or(STOCK.len()),
                t.name.clone().unwrap_or_default().to_lowercase(),
            )
        });
        // Say of each what the screen needs.
        list.into_iter()
            .map(|t| TemplateInfo {
                id: t.id.clone(),
                name: t.name.clone(),
                symbol: t.shown_symbol(),
                color: t.shown_color(),
                stock: t.stock,
                from: t.from.clone(),
                apps: t.current.apps.clone(),
                recipe: t.recipe.clone(),
                kits: t.kits.clone(),
                tools: t.tools(),
                needs_build: t.needs_build_now(&signed),
                building: self.building.contains(&t.id),
                updated_at: t.updated_at,
                failed: t.failed.clone(),
                failed_code: t.failed_code,
                can_undo: t.previous.is_some(),
                change: t.change,
                changed_from_stock: t.stock
                    && stock(&t.id).is_some_and(|s| {
                        sorted(&t.recipe)
                            != sorted(&s.packages.iter().map(|p| p.to_string()).collect::<Vec<_>>())
                    }),
                // For Advanced: which version this is, and how much room it takes.
                version: short_hash(&t.current.sha256),
                bytes: crate::bytes_on_disk(&self.version_path(&t.current)),
                built_from: BASE,
                // What is known of its data, and of its set-up.
                has_data: t.current.data.is_some(),
                data_version: t.current.data.as_ref().map(|d| short_hash(&d.digest)),
                data_bytes: t
                    .current
                    .data
                    .as_ref()
                    .map_or(0, |d| d.sectors * SECTOR as u64),
                lost: t.lost,
                changes: t.draft.as_ref().and_then(|d| d.of.clone()),
                // What the last update did, and what holds the next one back.
                changed_at: t.current.at,
                updated: t.current.changed.clone(),
                held: t.held,
                asks: t.asks.as_ref().map(|a| a.names.clone()).unwrap_or_default(),
            })
            .collect()
    }

    /// Returns an id for a template called `name` that no template has yet.
    pub(crate) fn unique_id(&self, name: &str) -> String {
        let base = match slug(name) {
            s if s.is_empty() => "template".to_string(),
            s => s,
        };
        let taken = |id: &str| self.templates.templates.contains_key(id) || stock(id).is_some();
        if !taken(&base) {
            return base;
        }
        (2..)
            .map(|n| format!("{base}-{n}"))
            .find(|id| !taken(id))
            .expect("some id is free")
    }

    /// Returns `name` tidied up, if a template may be called that. Fails if another one, apart from
    /// `except`, has that name.
    pub(crate) fn check_name(
        &self,
        name: &str,
        except: Option<&str>,
    ) -> Result<String, EngineError> {
        let name = crate::look::clean_name(name).ok_or(EngineError::TemplateName)?;
        let clash = self.templates.templates.values().any(|t| {
            Some(t.id.as_str()) != except
                // A draft that changes a template has that template's name.
                && t.draft.as_ref().is_none_or(|d| d.of.is_none())
                && t.name
                    .as_deref()
                    .is_some_and(|n| crate::look::same_name(n, &name))
        });
        if clash {
            return Err(EngineError::TemplateNameTaken(name));
        }
        Ok(name)
    }

    /// Duplicates template `from` under a new name, and returns the copy's id. This is instant: the
    /// copy shares the original's image and data until one of the two is changed.
    pub fn duplicate(&mut self, from: &str, name: &str) -> Result<String, EngineError> {
        let t = self.copy_of_template(from, name, true)?;
        self.add_template(t)
    }

    /// Duplicates a template without its data, so that what one Space holds never reaches another
    /// through its apps.
    pub(crate) fn duplicate_tools(
        &mut self,
        from: &str,
        name: &str,
    ) -> Result<String, EngineError> {
        let t = self.copy_of_template(from, name, false)?;
        self.add_template(t)
    }

    /// Records `t`, a new template, and returns its id.
    fn add_template(&mut self, t: Template) -> Result<String, EngineError> {
        self.require_terms()?;
        let id = t.id.clone();
        let before = self.templates.clone();
        self.templates.templates.insert(id.clone(), t);
        self.save_templates_or(before)?;
        Ok(id)
    }

    /// Returns a copy of template `from` called `name`, with its data or without, which is not
    /// recorded yet.
    pub(crate) fn copy_of_template(
        &self,
        from: &str,
        name: &str,
        data: bool,
    ) -> Result<Template, EngineError> {
        if is_appliance_template(from) {
            return Err(EngineError::Stock(from.into()));
        }
        // There must be room for one more, and the name must be free.
        if self.templates.templates.len() >= MAX_TEMPLATES {
            return Err(EngineError::TooManyTemplates(MAX_TEMPLATES));
        }
        let name = self.check_name(name, None)?;
        let mut src = self.template(from)?.clone();
        let color = src.shown_color();
        if !data {
            src.current.data = None;
        }
        // The copy has the same recipe and the same version, but no history: nothing to undo, no
        // failure.
        Ok(Template {
            id: self.unique_id(&name),
            name: Some(name),
            stock: false,
            from: Some(from.to_string()),
            recipe: src.recipe,
            kits: src.kits,
            lost: src.lost && src.current.data.is_some(),
            current: src.current,
            previous: None,
            change: None,
            updated_at: src.updated_at,
            failed: None,
            failed_code: None,
            // A copy of the user's own template keeps its symbol. A stock symbol belongs to the
            // stock template, so a copy of one starts with spark.
            symbol: if src.stock { None } else { src.symbol },
            // A copy keeps the colour it was made from.
            color: Some(color),
            draft: None,
            // What was undone, kept or asked for the original does not carry over.
            held: None,
            asks: None,
            may_go: Vec::new(),
        })
    }

    /// Renames one of the user's own templates. Stock templates keep their names.
    pub fn rename_template(&mut self, id: &str, name: &str) -> Result<(), EngineError> {
        self.set_template_look(id, name, None, None)
    }

    /// Gives one of the user's own templates a new name and, if given, a new symbol and colour.
    /// Fails for a stock template.
    pub fn set_template_look(
        &mut self,
        id: &str,
        name: &str,
        symbol: Option<Symbol>,
        color: Option<Color>,
    ) -> Result<(), EngineError> {
        if self.template(id)?.stock {
            return Err(EngineError::Stock(id.into()));
        }
        let name = self.check_name(name, Some(id))?;
        let before = self.templates.clone();
        let t = self.template_mut(id)?;
        t.name = Some(name);
        if symbol.is_some() {
            t.symbol = symbol;
        }
        if color.is_some() {
            t.color = color;
        }
        self.save_templates_or(before)
    }

    /// Deletes one of the user's own templates. Its Spaces move to `move_to` and keep their files.
    pub fn delete_template(&mut self, id: &str, move_to: &str) -> Result<(), EngineError> {
        if self.template(id)?.stock {
            return Err(EngineError::Stock(id.into()));
        }
        if id == move_to {
            return Err(EngineError::MovesToItself(id.into()));
        }
        self.template(move_to)?;
        if self.building.contains(id) {
            return Err(EngineError::Building(id.into()));
        }
        // Move its Spaces first, so that no Space is ever without a template.
        let users: Vec<String> = self
            .spaces
            .values()
            .filter(|r| r.template.as_deref() == Some(id))
            .map(|r| r.id.clone())
            .collect();
        for s in users {
            self.set_space_template(&s, move_to)?;
        }
        // Templates that were made from it now count as made from `move_to`.
        let before = self.templates.clone();
        for t in self.templates.templates.values_mut() {
            if t.from.as_deref() == Some(id) {
                t.from = Some(move_to.to_string());
            }
            // If it is being changed, the draft becomes a template of its own.
            if let Some(d) = t.draft.as_mut().filter(|d| d.of.as_deref() == Some(id)) {
                d.of = None;
            }
        }
        self.templates.templates.remove(id);
        self.save_templates_or(before)?;
        self.collect_images();
        Ok(())
    }

    /// Moves a Space to another template. Its files and settings stay, and so do the apps that the
    /// new template also has. A running Space gets the template at its next start.
    pub fn set_space_template(&mut self, space: &str, template: &str) -> Result<(), EngineError> {
        if let Some(r) = self.space(space).filter(|r| r.is_mac()) {
            return Err(EngineError::MacOnly(r.name.clone()));
        }
        if self.template(template)?.draft.is_some() || is_appliance_template(template) {
            return Err(EngineError::NoSuchTemplate(template.into()));
        }
        let installed: Vec<String> = self
            .template_apps(template)
            .into_iter()
            .map(|a| a.id)
            .collect();
        // Apps are turned off only if it is known what the new template holds.
        let known = self.template(template)?.current.apps.is_some();
        let record = self
            .spaces
            .get_mut(space)
            .ok_or_else(|| EngineError::NoSuchSpace(space.into()))?;
        let before = record.clone();
        record.template = Some(template.to_string());
        if known {
            record
                .apps
                .retain(|a| is_dev_app(a) || installed.contains(a));
        }
        self.save_change(space, before)
    }

    /// Undoes a template's last change: its previous version is the current one again, at once.
    pub fn undo(&mut self, id: &str) -> Result<(), EngineError> {
        if self.building.contains(id) {
            return Err(EngineError::Building(id.into()));
        }
        let before = self.templates.clone();
        let t = self.template_mut(id)?;
        // The previous version becomes the current one, and what it was built from becomes the
        // recipe.
        let previous = t
            .previous
            .take()
            .ok_or_else(|| EngineError::NothingToUndo(id.into()))?;
        t.recipe = previous.packages.clone();
        t.kits = previous.kits.clone();
        t.current = previous;
        // An undone update is never put on again by itself (UP-19).
        let undone = t.change == Some(Change::Update);
        if undone {
            t.held = Some(Hold {
                why: Why::Undone,
                at: crate::now(),
            });
        }
        t.asks = None;
        t.change = None;
        t.forget_failure();
        t.lost = false;
        // Save it, then turn off the apps that this version does not hold.
        let installed: Vec<String> = t
            .current
            .apps
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|a| a.id)
            .collect();
        self.save_templates_or(before)?;
        if undone {
            self.note_update("feed.update.undone", None);
        }
        self.narrow_spaces(id, &installed)?;
        self.collect_images();
        Ok(())
    }

    /// Turns off, in each Space on `template`, the apps that are not `installed` in it.
    pub(crate) fn narrow_spaces(
        &mut self,
        template: &str,
        installed: &[String],
    ) -> Result<(), EngineError> {
        let mut changed = false;
        for r in self.spaces.values_mut() {
            if r.template.as_deref() == Some(template) {
                let before = r.apps.len();
                r.apps.retain(|a| is_dev_app(a) || installed.contains(a));
                changed |= r.apps.len() != before;
            }
        }
        if changed {
            self.save()?;
        }
        Ok(())
    }

    /// Makes a template of the apps that are on in a Space ("Save these apps as a template"). It is
    /// a duplicate of the Space's template without the data. Returns its id, and the packages that
    /// a build must still remove; if there are none, the template is ready at once.
    pub fn save_space_apps(
        &mut self,
        space: &str,
        name: &str,
    ) -> Result<(String, Vec<String>), EngineError> {
        let record = self.record(space)?.clone();
        let template = record
            .template
            .clone()
            .ok_or_else(|| EngineError::Legacy(record.name.clone()))?;
        let apps = self.template_apps(&template);
        // The packages of apps that are on stay; every other package of the recipe goes.
        let keep: BTreeSet<String> = apps
            .iter()
            .filter(|a| record.apps.contains(&a.id))
            .map(|a| a.package.clone())
            .collect();
        let recipe = self.template(&template)?.recipe.clone();
        // A tool has no switch, so nobody turned it off.
        let tools = self.template(&template)?.tools();
        let remove: Vec<String> = recipe
            .iter()
            .filter(|p| !keep.contains(*p) && !tools.contains(p))
            .cloned()
            .collect();
        let id = self.duplicate_tools(&template, name)?;
        // It starts with the Space's own symbol and colour.
        let before = self.templates.clone();
        let t = self.template_mut(&id)?;
        t.symbol = record.symbol.or(Some(record.kind.defaults().symbol));
        t.color = Some(record.color);
        self.save_templates_or(before)?;
        Ok((id, remove))
    }

    /// Makes another Space with the apps of Space `from` ("Make another Space with these apps").
    ///
    /// `create` makes the Space on a new template of these apps, called `template_name` or the next
    /// free name after it. If `create` fails, the template is removed again. The new Space has the
    /// apps and kits that are on in `from`, and none of its files or settings. Returns the Space,
    /// its template, and the packages that a build must still take out of it.
    pub fn create_with_apps_of(
        &mut self,
        from: &str,
        template_name: &str,
        create: impl FnOnce(&mut Self, &str) -> Result<crate::SpaceRecord, EngineError>,
    ) -> Result<(crate::SpaceRecord, String, Vec<String>), EngineError> {
        self.require_terms()?;
        let source = self.record(from)?.clone();
        let name = self.free_template_name(template_name);
        let (template, remove) = self.save_space_apps(from, &name)?;
        let made = match create(self, &template) {
            Ok(r) => r,
            Err(e) => {
                self.templates.templates.remove(&template);
                self.write_back("templates", Self::save_templates);
                return Err(e);
            }
        };
        let r = self.spaces.get_mut(&made.id).expect("made above");
        let before = r.clone();
        // A template that was never built has no apps to turn on yet; its first build does that
        // (`fresh`).
        if !r.fresh {
            r.apps = source.apps.clone();
        }
        r.kits = source.kits.clone();
        let made = r.clone();
        self.save_change(&made.id, before)?;
        Ok((made, template, remove))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use crate::templates::BuildRequest;
    use crate::testkit::{app, built, built_kits, manager};
    use std::fs;

    /// The first run's Private Space waits for the Tor gateway. That template is not on the
    /// Templates screen, but whatever waits for it can see it, also when it is built.
    #[test]
    fn a_gateways_template_is_seen_by_what_waits_on_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        assert!(m.templates().iter().all(|t| t.id != "tor-gateway"));
        let tor = |m: &SpaceManager| {
            m.appliance_templates()
                .into_iter()
                .find(|t| t.id == "tor-gateway")
                .unwrap()
        };
        assert!(tor(&m).needs_build);
        let b = built_kits(&m, "tor-gateway", 3, &[], vec![]);
        m.commit_build(b).unwrap();
        assert!(!tor(&m).needs_build);
    }

    /// Every template has a symbol, and a copy or a template of saved apps gets the right one.
    #[test]
    fn templates_have_symbols_that_copies_and_saved_apps_carry() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let sym = |m: &SpaceManager, id: &str| {
            m.templates()
                .into_iter()
                .find(|t| t.id == id)
                .unwrap()
                .symbol
        };
        assert_eq!(
            ["everyday", "browser", "developer", "empty"].map(|id| sym(&m, id)),
            [Symbol::Book, Symbol::Globe, Symbol::Code, Symbol::Spark]
        );
        // A copy of a stock template starts with spark.
        let studio = m.duplicate("everyday", "Photo studio").unwrap();
        assert_eq!(sym(&m, &studio), Symbol::Spark);
        m.set_template_look(
            &studio,
            "Photo studio",
            Some(Symbol::Camera),
            Some(Color::Violet),
        )
        .unwrap();
        assert_eq!(sym(&m, &studio), Symbol::Camera);
        // A copy of the user's own template keeps its symbol, also when it is renamed.
        let copy = m.duplicate(&studio, "Studio copy").unwrap();
        assert_eq!(sym(&m, &copy), Symbol::Camera);
        m.rename_template(&copy, "Darkroom").unwrap();
        assert_eq!(sym(&m, &copy), Symbol::Camera);
        assert!(matches!(
            m.set_template_look("everyday", "Mine", Some(Symbol::Heart), None),
            Err(EngineError::Stock(_))
        ));
        let col = |m: &SpaceManager, id: &str| {
            m.templates()
                .into_iter()
                .find(|t| t.id == id)
                .unwrap()
                .color
        };
        assert_eq!(
            ["everyday", "browser", "developer", "empty"].map(|id| col(&m, id)),
            [Color::Teal, Color::Blue, Color::Amber, Color::Graphite]
        );
        assert_eq!(col(&m, &studio), Color::Violet);
        assert_eq!(
            col(&m, &copy),
            Color::Violet,
            "a copy keeps the colour it was made from"
        );
        // A template of a Space's apps starts with the Space's symbol.
        m.create(Kind::Work, None).unwrap();
        let (saved, _) = m.save_space_apps("work", "Work apps").unwrap();
        assert_eq!(sym(&m, &saved), Symbol::Briefcase);
        assert_eq!(
            m.templates()
                .into_iter()
                .find(|t| t.id == saved)
                .unwrap()
                .color,
            Color::Blue,
            "the Space's colour"
        );
        // The symbol is still there after a restart.
        drop(m);
        let m = manager(dir.path());
        assert_eq!(sym(&m, &studio), Symbol::Camera);
    }

    fn images(m: &SpaceManager) -> usize {
        fs::read_dir(m.images_dir()).map(|d| d.count()).unwrap_or(0)
    }

    /// A duplicate shares the image until one of the two changes, *Undo* brings the previous
    /// version back at once, and an image is deleted when no version names it (TP-3, TP-7).
    #[test]
    fn duplicates_share_images_and_undo_brings_the_last_version_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.prepare_build("everyday", BuildRequest::default())
            .unwrap();
        let b = built(
            &m,
            "everyday",
            1,
            &["firefox"],
            vec![app("firefox", "firefox")],
            Change::Build,
        );
        m.commit_build(b).unwrap();
        let office = m.duplicate("everyday", "My office").unwrap();
        assert_eq!(office, "my-office");
        assert_eq!(images(&m), 1, "a duplicate writes no image");
        assert!(matches!(
            m.duplicate("everyday", " my OFFICE "),
            Err(EngineError::TemplateNameTaken(_))
        ));
        // Names in other scripts, told apart as the user reads them.
        let (a, b) = (
            m.duplicate("everyday", "仕事"),
            m.duplicate("everyday", "بيتي"),
        );
        assert_ne!(a.unwrap(), b.unwrap());
        assert!(matches!(
            m.duplicate("everyday", "ＭＹ office"),
            Err(EngineError::TemplateNameTaken(_))
        ));
        assert!(matches!(
            m.duplicate("everyday", ""),
            Err(EngineError::TemplateName)
        ));
        assert_eq!(
            m.duplicate("everyday", "Everyday").unwrap(),
            "everyday-2",
            "ids never clash with stock"
        );

        let work = m.create_on(Kind::Work, None, &office).unwrap();
        assert_eq!(work.apps, ["firefox"]);
        // Install Thunderbird in My office only.
        let job = m
            .prepare_build(
                &office,
                BuildRequest {
                    add: vec!["thunderbird".into()],
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            (job.add.clone(), job.remove.clone()),
            (vec!["thunderbird".to_string()], vec![])
        );
        let b = built(
            &m,
            &office,
            2,
            &["firefox", "thunderbird"],
            vec![app("firefox", "firefox"), app("thunderbird", "thunderbird")],
            Change::Install,
        );
        let info = m.commit_build(b).unwrap();
        // The new version is My office's alone, and Everyday stays as it was.
        assert!(info.can_undo && info.change == Some(Change::Install));
        assert_eq!(images(&m), 2);
        assert!(m.installed(&office, "thunderbird") && !m.installed("everyday", "thunderbird"));
        m.set_app(&work.id, "thunderbird", true).unwrap();

        // Undone, the app is gone from the template and off in its Space, and the image is deleted.
        m.undo(&office).unwrap();
        assert!(!m.installed(&office, "thunderbird"));
        assert_eq!(
            m.space(&work.id).unwrap().apps,
            ["firefox"],
            "an app that is gone is off"
        );
        assert_eq!(
            m.templates()
                .iter()
                .find(|t| t.id == office)
                .unwrap()
                .recipe,
            ["firefox"]
        );
        assert!(m.undo(&office).is_err(), "one undo");
        assert_eq!(images(&m), 1, "the undone version's image went");
    }

    /// A Space that runs while its template gets a new version is behind until it starts again.
    #[test]
    fn a_running_space_is_behind_its_updated_template_until_it_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let build = |m: &mut SpaceManager, fill| {
            m.prepare_build("everyday", BuildRequest::default())
                .unwrap();
            let apps = vec![app("firefox", "firefox")];
            let b = built(m, "everyday", fill, &["firefox"], apps, Change::Build);
            m.commit_build(b).unwrap();
        };
        build(&mut m, 1);
        let work = m.create(Kind::Work, None).unwrap();
        assert!(!m.is_behind(&work.id), "not running");
        m.start(&work.id).unwrap();
        assert!(!m.is_behind(&work.id));
        build(&mut m, 2);
        assert!(m.is_behind(&work.id));
        m.lock(&work.id).unwrap();
        assert!(
            !m.is_behind(&work.id),
            "stopped: it starts with the new one"
        );
        m.start(&work.id).unwrap();
        assert!(!m.is_behind(&work.id));
        m.lock(&work.id).unwrap();
    }

    /// An app added to the template for one Space does not put another Space that runs on it
    /// behind, so nothing tells or restarts that Space. An update since then does (UP-27).
    #[test]
    fn another_spaces_new_app_leaves_a_running_space_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let build = |m: &mut SpaceManager, fill, ids: &[&str], change| {
            m.prepare_build("everyday", BuildRequest::default())
                .unwrap();
            let apps = ids.iter().map(|a| app(a, a)).collect();
            let mut b = built(m, "everyday", fill, ids, apps, change);
            b.upgrade = change == Change::Update;
            m.commit_build(b).unwrap();
        };
        build(&mut m, 1, &["firefox"], Change::Build);
        let work = m.create(Kind::Work, None).unwrap().id;
        let mine = m.create(Kind::Personal, None).unwrap().id;
        m.start(&work).unwrap();
        m.start(&mine).unwrap();
        build(&mut m, 2, &["firefox", "gimp"], Change::Install);
        m.set_app(&mine, "gimp", true).unwrap();
        build(&mut m, 3, &["firefox", "gimp", "vlc"], Change::Install);
        build(&mut m, 4, &["firefox", "gimp"], Change::Remove);
        assert!(!m.is_behind(&work) && !m.is_behind(&mine));
        let (apps, rest) = m.at_next_start(&work);
        assert!(
            apps.is_empty() && !rest.contains(&crate::NextStart::Update),
            "{rest:?}"
        );
        assert_eq!(m.at_next_start(&mine).0, ["gimp"]);
        assert!(m.update_rows(&|_| false).is_empty());
        assert!(m.restart_by_themselves(&|_| (false, false)).is_empty());
        // An update puts the Space behind, and an install after it does not hide that.
        build(&mut m, 5, &["firefox", "gimp"], Change::Update);
        assert!(m.is_behind(&work));
        build(&mut m, 6, &["firefox", "gimp", "vlc"], Change::Install);
        assert!(m.is_behind(&work));
        m.lock(&work).unwrap();
        m.lock(&mine).unwrap();
    }

    /// The new Space has the same apps on and nothing else of the first Space, and no template is
    /// left behind when no Space was made.
    #[test]
    fn another_space_gets_the_apps_of_one_and_a_failure_leaves_no_template() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.prepare_build("everyday", BuildRequest::default())
            .unwrap();
        let b = built(
            &m,
            "everyday",
            1,
            &["firefox", "evince"],
            vec![app("firefox", "firefox"), app("evince", "evince")],
            Change::Build,
        );
        m.commit_build(b).unwrap();
        let work = m.create(Kind::Work, None).unwrap();
        m.set_app(&work.id, "evince", false).unwrap();
        let before = m.templates().len();

        let failed = m.create_with_apps_of(&work.id, "Work apps", |_, _| {
            Err(EngineError::Build("no".into()))
        });
        assert!(failed.is_err());
        assert_eq!(m.templates().len(), before, "no template left behind");

        let on = |m: &mut SpaceManager, t: &str| m.create_on(Kind::Other, Some("Second"), t);
        let (made, template, remove) = m.create_with_apps_of(&work.id, "Work apps", on).unwrap();
        assert_eq!(made.apps, ["firefox"], "only what is on in Work");
        assert_eq!(made.template.as_deref(), Some(template.as_str()));
        assert_eq!(remove, ["evince"]);
        assert_eq!(m.space(&made.id).unwrap().apps, ["firefox"]);
        assert_eq!(m.space(&work.id).unwrap().template, work.template);

        // The second time the template gets the next free name instead of being refused.
        let on = |m: &mut SpaceManager, t: &str| m.create_on(Kind::Other, Some("Third"), t);
        let (_, again, _) = m.create_with_apps_of(&work.id, "Work apps", on).unwrap();
        assert_ne!(again, template);
    }

    /// Moving a Space keeps its files and the apps that the new template has; deleting a template
    /// moves its Spaces; stock templates can be neither renamed nor deleted (TP-5, TP-10).
    #[test]
    fn spaces_move_between_templates_and_deleting_one_moves_its_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        // Build two templates, one of which has an app more.
        for (t, fill, apps) in [
            (
                "everyday",
                1,
                vec![
                    app("firefox", "firefox"),
                    app("libreoffice-writer", "libreoffice-writer"),
                ],
            ),
            ("browser", 2, vec![app("firefox", "firefox")]),
        ] {
            m.prepare_build(t, BuildRequest::default()).unwrap();
            let recipe: Vec<&str> = apps.iter().map(|a| a.package.as_str()).collect();
            let b = built(&m, t, fill, &recipe, apps.clone(), Change::Build);
            m.commit_build(b).unwrap();
        }
        // Moved to the smaller one, a Space keeps the app that both have.
        let work = m.create(Kind::Work, None).unwrap();
        assert_eq!(work.apps, ["firefox", "libreoffice-writer"]);
        m.set_space_template(&work.id, "browser").unwrap();
        assert_eq!(m.space(&work.id).unwrap().apps, ["firefox"]);
        assert_eq!(
            m.space(&work.id).unwrap().template.as_deref(),
            Some("browser")
        );

        // The user's own template can be renamed, a stock one can be neither renamed nor deleted.
        let lab = m.duplicate("browser", "Lab").unwrap();
        m.rename_template(&lab, "Studio").unwrap();
        assert_eq!(
            m.templates()
                .iter()
                .find(|t| t.id == lab)
                .unwrap()
                .name
                .as_deref(),
            Some("Studio")
        );
        assert!(matches!(
            m.rename_template("browser", "Mine"),
            Err(EngineError::Stock(_))
        ));
        assert!(matches!(
            m.delete_template("everyday", "browser"),
            Err(EngineError::Stock(_))
        ));
        // Deleting a template moves its Space to the one named.
        m.set_space_template(&work.id, &lab).unwrap();
        assert!(m.delete_template(&lab, &lab).is_err());
        m.delete_template(&lab, "everyday").unwrap();
        assert_eq!(
            m.space(&work.id).unwrap().template.as_deref(),
            Some("everyday")
        );
        assert!(m.templates().iter().all(|t| t.id != lab));
    }

    /// A Space's apps become a template, and a changed stock template can be reset (TP-9, TP-11).
    #[test]
    fn a_space_s_apps_become_a_template_and_stock_templates_reset() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.prepare_build("everyday", BuildRequest::default())
            .unwrap();
        let apps = vec![
            app("firefox", "firefox"),
            app("thunderbird", "thunderbird"),
            app("libreoffice-calc", "libreoffice-calc"),
        ];
        let stock: Vec<&str> = STOCK[0].packages.to_vec();
        let b = built(&m, "everyday", 1, &stock, apps, Change::Build);
        m.commit_build(b).unwrap();
        // Save the apps that are on: the build must take out all others.
        let work = m.create(Kind::Work, None).unwrap();
        m.set_app(&work.id, "libreoffice-calc", false).unwrap();
        let (lean, remove) = m.save_space_apps(&work.id, "Lean work").unwrap();
        assert_eq!(remove, ["libreoffice-writer", "libreoffice-calc", "evince"]);
        assert!(m.templates().iter().any(|t| t.id == lean));

        // Add an app to a stock template, which then counts as changed.
        let info = |m: &SpaceManager| {
            m.templates()
                .into_iter()
                .find(|t| t.id == "everyday")
                .unwrap()
        };
        assert!(!info(&m).changed_from_stock);
        m.prepare_build(
            "everyday",
            BuildRequest {
                add: vec!["gimp".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let mut more = stock.clone();
        more.push("gimp");
        let b = built(&m, "everyday", 2, &more, vec![], Change::Install);
        m.commit_build(b).unwrap();
        assert!(info(&m).changed_from_stock);
        // Its reset builds the stock recipe again, from the signed base.
        let req = m.reset_request("everyday").unwrap();
        assert!(req.from_base && req.remove == ["gimp"]);
        let job = m.prepare_build("everyday", req).unwrap();
        assert_eq!(
            job.recipe,
            STOCK[0]
                .packages
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
        );
        assert!(
            m.reset_request(&lean).is_err(),
            "only stock templates reset"
        );
    }
}
