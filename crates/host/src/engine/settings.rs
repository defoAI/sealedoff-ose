// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the app's own settings, such as the look and *Hide details*.
//!
//! They are in a file that any program of the user could change. So those that protect something
//! are also sealed under the key of the engine's records, and the sealed values win over the file.
//! Changing the file can't loosen them.
//!
//! How it works:
//! 1. At start, [`load_settings`] reads the file and [`sealed_settings`] puts the sealed values
//!    over it.
//! 2. A change goes through `App::change_settings`, which seals what protects something before the
//!    change takes effect, and then saves the file.
//! 3. [`remember_open`] keeps what a Space showed last, for the cards of Spaces whose user allowed
//!    that.
//!
//! Where it fits:
//! - `mod.rs` loads the settings. The page changes them, and `control/acts/doing.rs` may change two
//!   of them for an assistant.
//! - `lifecycle.rs` calls [`remember_open`] for every overview.

use super::errors::{explain, Refused, Res};
use super::App;
use crate::shell::{Handle, Shared};
use crate::spaces;
use crate::util::blocking;
use sealedoff_command::command;
use sealedoff_engine::SpaceManager;
use std::collections::HashMap;
use std::path::Path;

/// The app's own settings, kept in `app-settings.json` in the state folder.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    /// `system` (Match my Mac), `light` or `dark`.
    pub look: String,
    /// Whether the "with SealedOff" session also ends each time the Mac locks, so that starting a
    /// Space afterwards asks for Touch ID again. This closes no Space that doesn't ask before it
    /// opens.
    #[serde(default)]
    pub touch_id_after_lock: bool,
    /// Whether the line saying that Spaces stay open when the Mac locks was dismissed. An older
    /// settings file doesn't have this, so the line shows once. A new file starts with it set.
    #[serde(default)]
    pub stays_open_told: bool,
    /// How far the first run got (one of `ONBOARDING_STEPS`), or `done`. `resume_step` in `onboarding.rs` explains
    /// how steps saved by earlier versions are read. A password or key is never kept here.
    #[serde(default)]
    pub onboarding: Option<String>,
    /// The template that a Space was last started from, for the search at the top.
    #[serde(default)]
    pub last_template: Option<String>,
    /// The newer version of the terms whose notice on the Spaces page was dismissed.
    #[serde(default)]
    pub terms_newer_seen: Option<String>,
    /// Whether details are hidden: cards then name apps, but never what is open in them.
    #[serde(default)]
    pub hide_details: bool,
    /// The Spaces whose cards may show what was open in them, by the user's choice.
    #[serde(default)]
    pub remember: Vec<String>,
    /// What each of these Spaces showed last. It is outside the Space's own encryption, and is
    /// deleted as soon as the choice is taken back.
    #[serde(default)]
    pub remembered: HashMap<String, spaces::Remembered>,
}

/// What [`remember_open`] needs to know about one Space.
pub(crate) struct Seen<'a> {
    pub id: &'a str,
    /// Whether the Space is open now.
    pub open: bool,
    /// Whether the Space may be remembered at all.
    pub allowed: bool,
    /// What is open in it.
    pub items: &'a [spaces::OpenItem],
}

/// How many seconds the same items stand before their time is saved again. It keeps the file from
/// being written at every overview.
pub(super) const REMEMBER_REFRESH: u64 = 300;

/// Keeps what each open Space shows now, if its card may remember it, so that the card can show it
/// once the Space is stopped.
///
/// A Space that is gone, or that may no longer be remembered, loses the setting and what was kept.
/// Returns true if the settings changed and must be saved.
pub(crate) fn remember_open(s: &mut Settings, seen: &[Seen], now: u64) -> bool {
    let ok = |id: &str| seen.iter().any(|x| x.id == id && x.allowed);
    let before = (s.remember.len(), s.remembered.len());
    s.remember.retain(|id| ok(id));
    let on = s.remember.clone();
    s.remembered.retain(|id, _| on.contains(id));
    let mut changed = before != (s.remember.len(), s.remembered.len());
    for x in seen {
        if !x.open || x.items.is_empty() || !on.iter().any(|id| id == x.id) {
            continue;
        }
        let stale = match s.remembered.get(x.id) {
            Some(r) => r.items != x.items || now.saturating_sub(r.at) >= REMEMBER_REFRESH,
            None => true,
        };
        if stale {
            s.remembered.insert(
                x.id.to_string(),
                spaces::Remembered {
                    at: now,
                    items: x.items.to_vec(),
                },
            );
            changed = true;
        }
    }
    changed
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            look: "system".into(),
            touch_id_after_lock: false,
            // A new install never had Spaces that stopped at the lock, so there is nothing to tell.
            stays_open_told: true,
            onboarding: None,
            terms_newer_seen: None,
            last_template: None,
            hide_details: false,
            remember: Vec::new(),
            remembered: HashMap::new(),
        }
    }
}

/// Writes the settings to the file at `path`.
pub(super) fn save_settings(path: &Path, s: &Settings) -> Res<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(s).map_err(Refused::other)?)
        .and_then(|_| std::fs::rename(&tmp, path))
        .map_err(Refused::other)
}

/// Returns the settings that protect something, in the form the engine seals.
pub(super) fn choices(s: &Settings) -> sealedoff_engine::assistants::AppChoices {
    sealedoff_engine::assistants::AppChoices {
        touch_id_after_lock: s.touch_id_after_lock,
        hide_details: s.hide_details,
        remember: s.remember.clone(),
    }
}

/// Returns the settings from the file with the sealed ones put over them. A state folder from
/// before these were sealed has none, and then the file's values are taken once.
///
/// `whole` says whether the engine's own records could be trusted when it opened. If they could
/// not, a missing seal is no sign of an older folder, and the safest values are used.
pub(super) fn sealed_settings(mut s: Settings, m: &SpaceManager, whole: bool) -> Settings {
    if !whole && m.app_choices().is_none() {
        // These are sealed at once, because at the next start the engine's records will be whole
        // again.
        if let Err(e) = m.keep_app_choices(&Default::default()) {
            eprintln!("SealedOff: settings: {e}");
        }
    }
    match m.app_choices().or_else(|| (!whole).then(Default::default)) {
        Some(c) => {
            s.touch_id_after_lock = c.touch_id_after_lock;
            s.hide_details = c.hide_details;
            s.remember = c.remember;
            let on = s.remember.clone();
            s.remembered.retain(|id, _| on.contains(id));
        }
        None => {
            if let Err(e) = m.keep_app_choices(&choices(&s)) {
                eprintln!("SealedOff: settings: {e}");
            }
        }
    }
    s
}

/// Reads the settings from the file at `path`. A file that is missing or can't be read gives the
/// defaults.
pub(super) fn load_settings(path: &Path) -> Settings {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

impl App {
    /// Returns a copy of the app's settings as they are now.
    pub(crate) fn settings_now(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    /// Changes the settings with `f`, and returns them. Those that protect something are sealed
    /// before they take effect.
    ///
    /// The engine is locked first and the settings second, always in that order, and both stay
    /// locked to the end, so that of two changes at once neither undoes the other. Don't call it on
    /// the main thread: it waits for whoever holds the engine.
    fn change_settings(&self, f: impl FnOnce(&mut Settings) -> Res<()>) -> Res<Settings> {
        let m = self.desktop.engine.lock().unwrap();
        let mut now = self.settings.lock().unwrap();
        let mut s = now.clone();
        f(&mut s)?;
        let c = choices(&s);
        if m.app_choices().as_ref() != Some(&c) {
            m.keep_app_choices(&c).map_err(|e| explain(Box::new(e)))?;
        }
        *now = s;
        save_settings(&self.settings_path, &now)?;
        Ok(now.clone())
    }

    /// Remembers the template that a Space was last started from, for the search at the top.
    pub(crate) fn keep_last_template(&self, template: &str) {
        let mut s = self.settings.lock().unwrap();
        if s.last_template.as_deref() != Some(template) {
            s.last_template = Some(template.into());
            if let Err(e) = save_settings(&self.settings_path, &s) {
                eprintln!("SealedOff: settings: {e}");
            }
        }
    }
}

/// Returns the app's settings to the page.
#[command]
pub(super) fn settings(app: Shared<'_>) -> Settings {
    app.settings_now()
}

/// Changes the settings that are given, saves them at once, and returns all of them.
///
/// These are the look, Touch ID after the Mac locks, *Hide details*, and which notices were
/// dismissed.
#[command]
pub(super) async fn set_settings(
    handle: Handle,
    look: Option<String>,
    touch_id_after_lock: Option<bool>,
    stays_open_told: Option<bool>,
    terms_newer_seen: Option<String>,
    hide_details: Option<bool>,
) -> Res<Settings> {
    let known = |l: &String| ["system", "light", "dark"].contains(&l.as_str());
    if look.as_ref().is_some_and(|l| !known(l)) {
        return Err("unknown look".into());
    }
    blocking(move || {
        let app = handle.state();
        protecting_settings(app, touch_id_after_lock, hide_details, |s| {
            if let Some(l) = look {
                s.look = l;
            }
            if let Some(t) = stays_open_told {
                s.stays_open_told = t;
            }
            if let Some(v) = terms_newer_seen {
                s.terms_newer_seen = Some(v.chars().take(10).collect());
            }
        })
    })
    .await
}

/// Changes the settings that protect something, together with whatever `more` changes, and returns
/// all of them.
pub(crate) fn protecting_settings(
    app: &App,
    touch_id_after_lock: Option<bool>,
    hide_details: Option<bool>,
    more: impl FnOnce(&mut Settings),
) -> Res<Settings> {
    let s = app.change_settings(|s| {
        s.touch_id_after_lock = touch_id_after_lock.unwrap_or(s.touch_id_after_lock);
        s.hide_details = hide_details.unwrap_or(s.hide_details);
        more(s);
        Ok(())
    })?;
    if let Some(h) = hide_details {
        // The activity line and the menu bar panel hide details from now on too.
        app.desktop.hide_details(h);
    }
    Ok(s)
}

/// Lets the card of Space `id` show what was open in it, or stops that. Turning it off forgets at
/// once what was kept.
///
/// Whether a Space may be remembered at all is checked by the overview: a Space that may not loses
/// the setting there, before anything is kept.
#[command]
pub(super) async fn set_remember(handle: Handle, id: String, on: bool) -> Res<()> {
    crate::shell::spawn_blocking(move || {
        handle.state().change_settings(|s| {
            s.remember.retain(|x| x != &id);
            if on {
                s.remember.push(id.clone());
            } else {
                s.remembered.remove(&id);
            }
            Ok(())
        })
    })
    .await
    .map_err(Refused::other)?
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A card shows what was open only if the user turned that on for the Space. What was kept is
    /// forgotten when it is turned off, when the Space is deleted, or when the Space becomes one
    /// that may not be remembered.
    #[test]
    fn a_card_remembers_only_what_its_owner_let_it() {
        let item = |t: &str| spaces::OpenItem {
            app: "firefox".into(),
            title: t.into(),
        };
        let (a, b) = ([item("Budget")], [item("Notes")]);
        let seen = |open: bool, allowed: bool| {
            vec![
                Seen {
                    id: "work",
                    open,
                    allowed,
                    items: &a,
                },
                Seen {
                    id: "home",
                    open: true,
                    allowed: true,
                    items: &b,
                },
            ]
        };
        let mut s = Settings::default();
        assert!(
            !remember_open(&mut s, &seen(true, true), 100),
            "nothing is on"
        );
        assert!(s.remembered.is_empty(), "nothing is kept unasked");

        s.remember.push("work".into());
        assert!(remember_open(&mut s, &seen(true, true), 100));
        assert_eq!(s.remembered["work"].items, a.to_vec());
        assert!(
            !s.remembered.contains_key("home"),
            "only the Space that was asked for"
        );
        assert!(
            !remember_open(&mut s, &seen(true, true), 200),
            "the same items: not written again"
        );
        assert!(
            remember_open(&mut s, &seen(true, true), 100 + REMEMBER_REFRESH),
            "their time is"
        );

        // Stopped: what it showed last stays.
        assert!(!remember_open(&mut s, &seen(false, true), 900));
        assert_eq!(s.remembered["work"].items, a.to_vec());

        // No longer allowed, because it now goes through Tor or forgets: the setting and the items
        // go.
        assert!(remember_open(&mut s, &seen(false, false), 901));
        assert!(s.remember.is_empty() && s.remembered.is_empty());

        // Deleted: they go as well.
        s.remember.push("gone".into());
        s.remembered.insert(
            "gone".into(),
            spaces::Remembered {
                at: 1,
                items: a.to_vec(),
            },
        );
        assert!(remember_open(&mut s, &seen(true, true), 902));
        assert!(s.remember.is_empty() && s.remembered.is_empty());
    }

    // An older settings file still loads: its `autolock` setting is ignored, and the line about
    // Spaces staying open shows once. A new install never shows that line.
    #[test]
    fn a_settings_file_from_before_loads_and_tells_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("app-settings.json");
        std::fs::write(
            &p,
            br#"{"look":"dark","autolock":true,"onboarding":"done"}"#,
        )
        .unwrap();
        let s = load_settings(&p);
        assert_eq!(s.look, "dark");
        assert!(!s.touch_id_after_lock);
        assert!(!s.stays_open_told, "an update tells once");
        assert!(
            Settings::default().stays_open_told,
            "a new install has nothing to be told"
        );
        save_settings(&p, &s).unwrap();
        let written = std::fs::read_to_string(&p).unwrap();
        assert!(!written.contains("autolock"), "{written}");
    }
}
