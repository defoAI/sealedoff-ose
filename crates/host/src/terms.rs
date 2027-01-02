// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the terms of the app around the engine, shows them, and passes the user's agreement on.
//!
//! The app hands over its terms as it connects. Nothing can be done until the user agreed to them, and
//! an app that hands over none can do nothing. The engine enforces that, so a
//! mistake in the page can't skip it, and the text that the page shows is the very text whose hash is
//! recorded.
//!
//! How it works:
//! 1. The app's first message has its terms, and [`given`] hands them to the engine.
//! 2. The page asks for them, with where the user's agreement stands (`terms`), and for each full
//!    text (`terms_text`).
//! 3. The page sends back what it showed (`agree_to_terms`), and the engine keeps that as a sealed
//!    record.
//!
//! Where it fits:
//! - Called by `door.rs` and by the page. `engine/paths.rs` sets the terms again on an engine that is
//!   opened anew.
//! - The rules, and the record of the agreement, are in the engine's `terms.rs`.

use crate::engine::{engine, App, Res};
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_engine::terms::{Shown, Standing, Terms};
use std::sync::Mutex;

/// The terms that the app handed over.
static GIVEN: Mutex<Option<sealedoff_api::Terms>> = Mutex::new(None);

/// The licences of the software that SealedOff contains.
const NOTICES_TEXT: &str = include_str!("../legal/third-party.txt");

/// A text that is only a stand-in begins with this word.
const PLACEHOLDER: &str = "PLACEHOLDER";

/// Returns what the app handed over.
fn texts() -> Option<sealedoff_api::Terms> {
    GIVEN.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Returns the version and the hashes of the terms, for the engine. `None` if there are none.
pub fn carried() -> Option<Terms> {
    let t = texts()?;
    Terms::new(&t.version, &t.gate, &t.terms, &t.privacy).ok()
}

/// Takes the terms of the app that connects. From now on nothing is used until they are agreed to.
/// Fails if they are not well formed, and the app is then not let in.
pub(crate) fn given(app: &App, t: sealedoff_api::Terms) -> Result<(), String> {
    let terms = Terms::new(&t.version, &t.gate, &t.terms, &t.privacy).map_err(|e| e.to_string())?;
    *GIVEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(t);
    {
        let mut m = app.desktop.engine.lock().unwrap_or_else(|e| e.into_inner());
        m.set_terms(terms);
        crate::journeys::agrees(&mut m)?;
    }
    // After an update the Spaces that keep running could not be offered before the app was here.
    crate::alwayson::tell_waiting(&app.handle, &app.desktop);
    Ok(())
}

/// The terms as the page needs them: what it shows, and what it sends back when the user agrees.
#[derive(serde::Serialize)]
pub struct TermsView {
    pub version: String,
    pub terms_sha256: String,
    pub privacy_sha256: String,
    /// The language that the texts are in.
    pub language: String,
    /// Whether a text is only a stand-in, which happens in development and trial builds.
    pub placeholder: bool,
    /// Whether the user has agreed, and to which version.
    #[serde(flatten)]
    pub standing: Standing,
}

/// Returns the terms that this app carries, and whether they are agreed.
#[command]
pub(crate) async fn terms(app: Shared<'_>) -> Res<TermsView> {
    let given = texts().ok_or("this app has no terms")?;
    let own = carried().ok_or("this app has no terms")?;
    engine(app, move |m| {
        // The engine has the terms since the app connected.
        let t = m.terms().cloned().unwrap_or(own);
        Ok(TermsView {
            version: t.version,
            terms_sha256: t.terms_sha256,
            privacy_sha256: t.privacy_sha256,
            placeholder: given.terms.starts_with(PLACEHOLDER)
                || given.privacy.starts_with(PLACEHOLDER),
            language: given.language,
            standing: m.terms_standing(),
        })
    })
    .await
}

/// Returns the full text of `which`: `terms`, `privacy` or `notices`.
#[command]
pub(crate) fn terms_text(which: String) -> Res<String> {
    let given = || texts().ok_or("this app has no terms");
    match which.as_str() {
        "terms" => Ok(given()?.terms),
        "privacy" => Ok(given()?.privacy),
        "notices" => Ok(NOTICES_TEXT.into()),
        _ => Err("no such text".into()),
    }
}

/// Records that the user agreed to the terms that the page showed them.
///
/// `version` and the two hashes are what `terms` returned to the page. Fails if `language` is not
/// the language of the texts, or if the engine finds that these are not the terms it holds.
#[command]
pub(crate) async fn agree_to_terms(
    app: Shared<'_>,
    version: String,
    terms_sha256: String,
    privacy_sha256: String,
    language: String,
) -> Res<()> {
    if texts().is_none_or(|t| t.language != language) {
        return Err("the terms were not shown in that language".into());
    }
    let app_version = format!(
        "{} ({})",
        crate::shell::VERSION,
        if cfg!(debug_assertions) {
            "development"
        } else {
            "release"
        }
    );
    let shown = Shown {
        version,
        terms_sha256,
        privacy_sha256,
    };
    engine(app, move |m| {
        m.agree_to_terms(&shown, &app_version, &language)
            .map(|_| ())
    })
    .await
}

/// Quits SealedOff because the user did not agree now. Nothing is written or changed. In the
/// journeys, the tests that click through the app, the answer is only noted, so that the test can
/// go on.
#[command]
pub(crate) fn terms_not_now(app: Shared<'_>) {
    if crate::journeys::enabled() {
        crate::journeys::note_not_now();
        return;
    }
    crate::alwayson::quit(&app.handle);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_engine_without_an_app_has_no_terms() {
        assert!(carried().is_none());
        assert!(terms_text("terms".into()).is_err());
        assert!(terms_text("notices".into()).is_ok());
    }

    #[test]
    fn the_notices_are_the_generated_file() {
        assert!(NOTICES_TEXT.starts_with("Third-party notices"));
        for part in [
            "== Rust crates",
            "== From Alpine Linux",
            "== The licence texts",
        ] {
            assert!(NOTICES_TEXT.contains(part), "no {part}");
        }
        // The image contains GPL software, so its licence and the way to get its source must be
        // there.
        assert!(NOTICES_TEXT.contains("GNU GENERAL PUBLIC LICENSE"));
        assert!(NOTICES_TEXT.contains("at least three years"));
    }
}
