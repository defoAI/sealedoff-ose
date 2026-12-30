// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes a new Space: its id, its record, its disk and its key.
//!
//! A Space begins as a record, an empty encrypted home disk and a fresh key. No virtual machine is
//! started here. The id names the Space's files and never changes, even when the user renames the
//! Space.
//!
//! How it works (`create_space`):
//! 1. The template and the name are checked, and a free id is found.
//! 2. The record is filled in from the kind of Space and from what the user chose
//!    ([`SpaceChoices`]).
//! 3. A key is generated, the home disk is made with it, and the key is stored wrapped.
//! 4. The record is saved. If that fails, disk and key are removed again.
//!
//! Where it fits:
//! - Called by the app's *New Space*, by `personas.rs`, and by `assistants/change.rs` for an
//!   assistant.
//! - A Mac Space is made in `macs.rs`, a throwaway in `throwaways.rs`, a Space from a template with
//!   data in `templates/data/copy.rs`, and one from a Space file in `spacefile.rs`.
//! - `start.rs` starts what is made here.

use crate::appliances::Internet;
use crate::kinds::Kind;
use crate::look::{Color, Symbol};
use crate::{file_rw, look, templates, EngineError, SpaceManager, SpaceRecord};
use sealedoff_policy::{Level, Settings};
use sealedoff_storage::{Layered, VolumeKey};
use std::fs;

/// Turns a Space's name into the form of an id: lower-case ASCII letters, digits and dashes.
pub fn slug(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    s.trim_matches('-').to_string()
}

/// What is chosen for a new Space. [`SpaceChoices::of`] gives the choices a kind starts with.
#[derive(Debug, Clone)]
pub struct SpaceChoices<'a> {
    pub kind: Kind,
    /// `None` uses the kind's name, in SealedOff's language.
    pub name: Option<&'a str>,
    /// The id of the template it is built on.
    pub template: &'a str,
    /// `None` uses the colour suggested for the kind, and for the symbol the kind's own.
    pub color: Option<Color>,
    pub symbol: Option<Symbol>,
    /// Whether the Space is airgapped, which can never be changed later. It then gets the settings
    /// for that, whatever `start` says.
    pub airgapped: bool,
    /// The settings chosen in *New Space*. `None` uses those the kind starts with.
    pub start: Option<Settings>,
}

impl SpaceChoices<'_> {
    /// Returns the choices for a Space of `kind` with nothing else chosen.
    pub fn of(kind: Kind) -> Self {
        SpaceChoices {
            kind,
            name: None,
            template: SpaceManager::default_template(kind),
            color: None,
            symbol: None,
            airgapped: kind.defaults().internet == Internet::Airgapped,
            start: None,
        }
    }
}

impl SpaceManager {
    /// Makes a Space from one choice, its kind (SP-1). Colour, settings and template, and the name
    /// if none is given, come from the kind.
    pub fn create(&mut self, kind: Kind, name: Option<&str>) -> Result<SpaceRecord, EngineError> {
        self.create_on(kind, name, Self::default_template(kind))
    }

    /// Returns the colour a new Space of `kind` gets: the kind's own, unless another Space has it.
    /// Then it is the first colour that no Space has, leaving out Red, or the kind's own if all are
    /// taken.
    pub fn suggested_color(&self, kind: Kind) -> Color {
        let own = kind.defaults().color;
        let used = |c: Color| self.spaces().any(|r| r.color == c);
        if !used(own) {
            return own;
        }
        Color::ALL
            .into_iter()
            .find(|c| *c != Color::Red && !used(*c))
            .unwrap_or(own)
    }

    /// Changes the displayed name, colour and symbol of Space `id`, running or not. Its id, files
    /// and account stay the same. Fails if another Space has the name.
    pub fn set_look(
        &mut self,
        id: &str,
        name: Option<&str>,
        color: Option<Color>,
        symbol: Option<Symbol>,
    ) -> Result<SpaceRecord, EngineError> {
        // Check the new name.
        let name = match name {
            Some(n) => {
                let n = look::clean_name(n).ok_or(EngineError::SpaceName)?;
                if self
                    .spaces()
                    .any(|r| r.id != id && look::same_name(&r.name, &n))
                {
                    return Err(EngineError::SpaceNameTaken(n));
                }
                Some(n)
            }
            None => None,
        };
        let record = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        let before = record.clone();
        if let Some(n) = name {
            record.name = n;
            // The name is now the user's own, no longer an assistant's.
            if let Some(b) = record.by_assistant.as_mut() {
                b.named = false;
            }
        }
        if let Some(c) = color {
            record.color = c;
        }
        if let Some(s) = symbol {
            record.symbol = Some(s);
        }
        let record = record.clone();
        self.save_change(id, before)?;
        Ok(record)
    }

    /// Makes a Space of `kind` on a chosen template (TP-1).
    pub fn create_on(
        &mut self,
        kind: Kind,
        name: Option<&str>,
        template: &str,
    ) -> Result<SpaceRecord, EngineError> {
        self.create_space(SpaceChoices {
            name,
            template,
            ..SpaceChoices::of(kind)
        })
    }

    /// Makes a Space from the choices in `new`: its record, disk and key. It starts with every app
    /// of its template turned on (one per package); if the template is not built yet, they are
    /// turned on once it is.
    pub fn create_space(&mut self, new: SpaceChoices<'_>) -> Result<SpaceRecord, EngineError> {
        self.require_terms()?;
        // A Mac Space is made by `create_mac`, not as a Linux Space.
        if new.kind == Kind::Mac {
            return self.create_mac(new.name, new.color, new.symbol);
        }
        let template = self
            .template(new.template)
            .ok()
            .filter(|t| t.draft.is_none())
            .ok_or_else(|| EngineError::NoSuchTemplate(new.template.into()))?
            .clone();
        let kind = new.kind.defaults();
        // A Space from a template that holds data must begin with a copy of that data, which
        // `prepare_from` makes; it cannot be made here. A Space that forgets keeps no data, so it
        // can.
        if template.current.data.is_some() && !kind.disposable {
            return Err(EngineError::HoldsData(new.template.into()));
        }
        // Fill in the record: the id and look, then the settings and the way to the internet.
        let (id, name) = self.new_space_id(new.name, new.kind)?;
        let color = new.color.unwrap_or_else(|| self.suggested_color(new.kind));
        let symbol = new.symbol.unwrap_or(kind.symbol);
        let mut record = SpaceRecord::new(id, name, new.kind, kind.level, color, symbol);
        record.disposable = kind.disposable;
        record.template = Some(new.template.to_string());
        if new.airgapped {
            record.protection = Level::NoInternet.settings();
            record.internet = Internet::Airgapped;
        } else {
            match new.start {
                Some(chosen) => record.protection = chosen,
                None => {
                    let sound = self.new_spaces_sound();
                    record.protection.sound = sound.unwrap_or(record.protection.sound);
                }
            }
            // If the kind would start airgapped but this Space must not be, the record's default
            // stays, and the Space goes online like any other.
            if kind.internet != Internet::Airgapped {
                record.internet = kind.internet;
            }
        }
        // Turn on the template's apps, or mark the record so that this happens after the build.
        match &template.current.apps {
            Some(apps) if !template.needs_build_now(&self.signed()) => {
                record.apps = templates::default_apps(apps);
            }
            _ => record.fresh = true,
        }
        // Make the key and the empty home disk, store the key wrapped, and save the record.
        let key = VolumeKey::generate()?;
        let top = self.top_path(&record.id);
        Layered::create(self.private_base()?, file_rw(&top, true)?, &key)?;
        record.key_mark = self.store_key(&record.id, &key)?;
        self.add_space(record.clone())?;
        Ok(record)
    }

    /// Returns a new Space's id and its cleaned name: `name`, or the kind's name in SealedOff's
    /// language if none is given. The id made from the kind's name is the same in every language.
    /// Fails if another Space has the name.
    pub(crate) fn new_space_id(
        &self,
        name: Option<&str>,
        kind: Kind,
    ) -> Result<(String, String), EngineError> {
        let (name, named) = match name {
            Some(n) => {
                let n = look::clean_name(n).ok_or(EngineError::SpaceName)?;
                (n.clone(), n)
            }
            None => (kind.its_name(), kind.defaults().name.to_string()),
        };
        let taken = |n: &str| look::same_name(n, &name);
        if self.spaces().any(|r| taken(&r.name)) || self.copying.values().any(|n| taken(n)) {
            return Err(EngineError::SpaceNameTaken(name));
        }
        Ok((self.free_space_id(&named), name))
    }

    /// Returns a free id for a Space called `name`.
    pub(crate) fn free_space_id(&self, name: &str) -> String {
        // The id names the Space's files and account and never changes. A renamed Space may still
        // have the id that the new name would get, so the new Space takes the next free number.
        let base = match slug(name) {
            s if s.is_empty() => "space".to_string(),
            // Ids that start with `throwaway` are reserved for throwaways: a Space named "Throwaway
            // 1" must not get the account of throwaway 1 (`_sealedoff_throwaway_1`).
            s if s.starts_with("throwaway") => format!("space-{s}"),
            s => s,
        };
        (1..)
            .map(|n| {
                if n == 1 {
                    base.clone()
                } else {
                    format!("{base}-{n}")
                }
            })
            .find(|id| {
                // Files under an id that no Space has are those of one whose record was lost. A new Space
                // would replace them.
                let left = self.key_path(id).exists() || self.top_path(id).exists();
                !left && !self.spaces.contains_key(id) && !self.copying.contains_key(id)
            })
            .expect("a free id")
    }

    /// Makes the Vault on the first run with this state folder, if it has no Spaces: airgapped, on
    /// the Passwords template (KeePassXC). The marker file `first-run` says that this was done, so
    /// a deleted Vault does not come back. The marker is written whether or not a Vault was made; a
    /// folder that already had Spaces never gets one.
    pub fn first_run(&mut self) -> Result<Option<SpaceRecord>, EngineError> {
        self.require_terms()?;
        let marker = self.dir.join("first-run");
        if marker.exists() {
            return Ok(None);
        }
        let made = if self.spaces.is_empty() {
            Some(self.create_space(SpaceChoices {
                airgapped: true,
                ..SpaceChoices::of(Kind::Vault)
            })?)
        } else {
            None
        };
        fs::write(&marker, b"SealedOff first run\n")?;
        Ok(made)
    }
}
