// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Brings SealedOff's own window forward, and posts the notification that every Space is ready.
//!
//! Where it fits:
//! - [`show_main`] is called wherever a click outside the window needs it: in the menus, the menu
//!   bar panel, notifications and the Dock.
//! - [`notify_ready`] is called by `onboarding.rs` at the end of the first run.

use crate::notify::Click;
use crate::shell::Handle;

/// Returns the names as a list in SealedOff's language, such as "Vault, Personal and Incognito".
pub(crate) fn and_list(t: &sealedoff_desktop_macos::Strings, names: &[String]) -> String {
    t.list(&names.iter().map(String::as_str).collect::<Vec<_>>())
}

/// Posts the notification *Your Spaces are ready*.
///
/// If macOS can't show it (in a development build outside an app bundle, or with notifications
/// turned off for SealedOff), the Dock icon bounces instead.
pub(super) fn notify_ready(handle: &Handle, names: &[String]) {
    let strings = sealedoff_desktop_macos::Strings::load();
    let title = strings.t("onb.notify.title", &[]);
    // On a Mac without Touch ID the Spaces open with the Mac's password, so the text says that.
    let body_key = if handle.state().touch_id {
        "onb.notify.body"
    } else {
        "onb.notify.bodyMac"
    };
    let body = strings.t(body_key, &[("names", &and_list(&strings, names))]);
    if !crate::notify::post(
        handle,
        "sealedoff.first-run.ready",
        &title,
        &body,
        "",
        Click::FirstRun,
    ) {
        crate::notify::bounce(handle);
    }
}

/// Brings SealedOff's window to the front, or starts the app if it is not running.
pub(crate) fn show_main(handle: &Handle) {
    handle.window().show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notification_names_the_spaces_in_plain_words() {
        let t = sealedoff_desktop_macos::Strings::load();
        let n = |v: &[&str]| and_list(&t, &v.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert_eq!(n(&["Vault"]), "Vault");
        assert_eq!(n(&["Vault", "Personal"]), "Vault and Personal");
        assert_eq!(
            n(&["Vault", "Personal", "Incognito"]),
            "Vault, Personal and Incognito"
        );
    }
}
