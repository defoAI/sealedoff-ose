// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Watches SealedOff's own window, changes the terms, and opens the engine again, for the journeys.
//!
//! The two that change the window itself, `test_resize` and `test_close_main`, are the app's.
//!
//! Where it fits:
//! - The commands are called by the journeys about a Space's life, the activity, the start of the
//!   app and the first run (the Mac app's journeys).
//! - The key store for development, whose behaviour some of them change, is in
//!   `crates/engine/src/devkeys.rs`.

use crate::shell::{Handle, Shared};
use sealedoff_command::command;
use sealedoff_engine::devkeys::DevKeyStore;

/// Changes the terms' version to `version`, as an update with new terms would, so that the user has
/// to agree again. The texts stay the same.
#[command]
pub fn test_terms_change(app: Shared<'_>, version: String) -> Result<(), String> {
    let mut t = crate::terms::carried().ok_or("no terms")?;
    (t.version, t.gate) = (version.clone(), version);
    app.desktop.engine.lock().unwrap().set_terms(t);
    Ok(())
}

/// Stops everything, lets `f` change the state folder, and opens the engine again on it.
async fn reopened(
    app: Shared<'_>,
    f: impl FnOnce(&std::path::Path) -> std::io::Result<()> + Send + 'static,
) -> Result<(), String> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || {
        d.stop_all().map_err(|e| e.to_string())?;
        let mut engine = d.engine.lock().unwrap();
        f(&crate::engine::state_dir()).map_err(|e| e.to_string())?;
        *engine = crate::engine::open_engine().map_err(|e| e.to_string())?.0;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Makes the state folder look as if it had been copied to another Mac, by removing the key store's
/// own key.
#[command]
pub async fn test_another_mac(app: Shared<'_>) -> Result<(), String> {
    reopened(app, DevKeyStore::move_to_another_mac).await
}

/// Sets whether Touch ID is given or refused from now on. If it is refused, the engine is opened
/// again, and SealedOff has to ask.
#[command]
pub async fn test_touch_id(app: Shared<'_>, given: bool) -> Result<(), String> {
    if given {
        return DevKeyStore::refuse(&crate::engine::state_dir(), false).map_err(|e| e.to_string());
    }
    reopened(app, |dir| DevKeyStore::refuse(dir, true)).await
}

/// Returns whether the main window is on the screen. While the first run is setting up, closing the
/// window only hides it.
#[command]
pub fn test_window_visible(handle: Handle) -> bool {
    handle.window().seen().visible
}

/// Shows the main window, as a click on the Dock icon does.
#[command]
pub fn test_reopen(handle: Handle) {
    crate::engine::show_main(&handle);
}

/// Asks to quit, as the menu does. Returns whether the page was told to ask the user first.
#[command]
pub fn test_quit_request(handle: Handle) -> bool {
    crate::alwayson::ask_before_quit(&handle)
}
