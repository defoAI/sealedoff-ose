// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lets the journeys read the window for a secret, type in it and press its buttons.
//!
//! Where it fits:
//! - The journeys' helper `secret` (the Mac app's journeys) calls these commands.
//! - The windows are in `../secrets.rs`, and are drawn by `crates/platform-macos/src/secret.rs`.

use crate::engine::{engine, Res};
use crate::shell::Shared;
use crate::waysin;
use sealedoff_command::command;
use sealedoff_platform_macos::secret::{self, Looks};
use std::path::PathBuf;
use std::sync::Mutex;
use zeroize::Zeroizing;

/// Returns what the window shows, or `None` while there is none.
#[command]
pub fn test_secret() -> Option<Looks> {
    secret::seen()
}

/// Types `text` into the field `id`. Returns whether there is such a field.
#[command]
pub fn test_secret_type(id: String, text: String) -> bool {
    secret::type_in(&id, &text)
}

/// Presses `ok`, `cancel`, `link:<id>` or `choice:<id>:<value>`. Returns whether it could be pressed.
#[command]
pub fn test_secret_press(what: String) -> bool {
    secret::press(&what)
}

/// Makes sure that there is a master password, and that it is `password`. Returns a new recovery key,
/// kept and saved where the file panel says, for the journey that comes back from another Mac.
#[command]
pub async fn test_new_key(app: Shared<'_>, password: String) -> Res<String> {
    let password = Zeroizing::new(password);
    if !engine(app, |m| Ok(m.recovery().set)).await? {
        waysin::set_up_recovery(app, password.clone()).await?;
    }
    let key = waysin::new_recovery_key(app, password).await?;
    engine(app, |m| m.keep_recovery_key()).await?;
    waysin::save_key(app, &key, "today").await?;
    Ok(key.to_string())
}

/// Changes the master password from `now` to `password`.
#[command]
pub async fn test_change_password(app: Shared<'_>, now: String, password: String) -> Res<()> {
    waysin::change_master_password(app, Zeroizing::new(now), Zeroizing::new(password)).await
}

/// Returns the recovery key that is in the file the panel chose.
#[command]
pub async fn test_read_key(app: Shared<'_>) -> Res<Option<String>> {
    Ok(waysin::read_key(app).await?.map(|k| k.to_string()))
}

/// The VPN's file that the panel chooses next.
static VPN: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Writes `text` to a file with the name `name`, which the panel for a VPN's file chooses from now on.
#[command]
pub fn test_vpn_file(name: String, text: String) -> Result<(), String> {
    let at = crate::engine::state_dir().join(name);
    std::fs::write(&at, text).map_err(|e| e.to_string())?;
    *VPN.lock().unwrap() = Some(at);
    Ok(())
}

/// Returns the VPN's file that the panel chose, or `None` if no test runs.
pub fn pretend_vpn_file() -> Option<Option<PathBuf>> {
    super::enabled().then(|| VPN.lock().unwrap().clone())
}
