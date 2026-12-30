// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Does what the app's *Files* menu says, and clears away what earlier versions put into Finder.
//!
//! The menus themselves are the app's.
//!
//! Where it fits:
//! - The app calls [`files_menu`] and [`files_from_menu`]. `mod.rs` calls [`remove_quick_actions`] at the start.

use super::window::show_main;
use super::{engine, Refused, Res};
use crate::shell::{Handle, Shared};
use sealedoff_command::command;
use std::path::Path;

/// Opens *Files* of Space `id`, as the button on the Space's page does.
///
/// If something stands in the way, the user is told in an alert or in the window that comes
/// forward, because a menu has nowhere to show it.
#[command]
pub(super) async fn files_from_menu(handle: Handle, id: String) {
    let app = handle.state();
    let files = sealedoff_desktop_macos::FILES.to_string();
    let Err(e) = super::open_staged(app, id.clone(), files).await else {
        return;
    };
    let h = handle;
    if e == Refused::Busy {
        // The Space's card shows what else is being done to it.
        handle.run_on_main_thread(move || show_main(&h));
    } else if e.asks_on_the_screen() {
        handle.run_on_main_thread(move || {
            show_main(&h);
            h.emit("panel-go", ("start", id));
        });
    } else {
        let _ = crate::shell::spawn_blocking(move || e.tell()).await;
    }
}

/// Returns the Spaces that the *Files* menu has an item for, as pairs of id and name.
#[command]
pub(super) async fn files_menu(app: Shared<'_>) -> Res<Vec<(String, String)>> {
    engine(app, |m| {
        Ok(m.spaces()
            .filter(|r| !r.throwaway && r.template.is_some())
            .map(|r| (r.id.clone(), r.name.clone()))
            .collect())
    })
    .await
}

/// Removes the Finder actions that versions up to 0.4.0 wrote into `services`
/// (`~/Library/Services`). Returns whether there were any.
///
/// They handed files to a socket that no longer exists: Finder's entry now comes from the app
/// itself. Only a workflow that contains both our id and that socket is removed.
pub(super) fn remove_quick_actions(services: &Path) -> bool {
    // The id of the bundle that those versions wrote into each workflow.
    const OURS: &str = "8C7E4C67-3F0A-4F0E-9C5B-1D7A1E2B3C42";
    let mut gone = false;
    for old in std::fs::read_dir(services).into_iter().flatten().flatten() {
        let (at, name) = (old.path(), old.file_name());
        let ours = name.to_string_lossy().ends_with(".workflow")
            && old.file_type().is_ok_and(|t| t.is_dir())
            && std::fs::read_to_string(at.join("Contents/document.wflow"))
                .is_ok_and(|d| d.contains(OURS) && d.contains("/send.sock"));
        gone |= ours && std::fs::remove_dir_all(&at).is_ok();
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Finder actions of earlier versions are removed, and nobody else's.
    #[test]
    fn the_old_quick_action_goes_and_others_stay() {
        let dir = tempfile::tempdir().unwrap();
        let put = |name: &str, doc: &str| {
            let at = dir.path().join(name).join("Contents");
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("document.wflow"), doc).unwrap();
        };
        let id = "8C7E4C67-3F0A-4F0E-9C5B-1D7A1E2B3C42";
        put(
            "Send to a Space….workflow",
            &format!("{id} /tmp/x/send.sock"),
        );
        put("Mine.workflow", "my own script /tmp/x/send.sock");
        put("Copy.workflow", id);
        assert!(remove_quick_actions(dir.path()));
        assert!(!dir.path().join("Send to a Space….workflow").exists());
        assert!(dir.path().join("Mine.workflow").exists());
        assert!(dir.path().join("Copy.workflow").exists());
        assert!(!remove_quick_actions(dir.path()));
    }
}
