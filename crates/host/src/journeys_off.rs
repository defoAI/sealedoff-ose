// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Stands in for the journeys (`journeys/`) in every build without the feature `ui-test`, which
//! every release is.
//!
//! The journeys are tests that click through the app. In a few places the app asks them for an
//! answer before it asks the Mac or the user, or tells them what it did. This file has the same
//! functions, but none of them gives an answer or keeps anything, and `SEALEDOFF_UI_TEST` has no
//! effect. It is all that a release has of the journeys.
//!
//! Where it fits:
//! - `lib.rs` compiles this file under the name `journeys` unless the feature `ui-test` is on.
//! - A function that is added to `journeys/` and called by the app needs its stand-in here.

use sealedoff_command::command;
use sealedoff_desktop_macos::Desktop;
use std::sync::Arc;

/// Returns `false`: this build has no journeys, whatever the environment says.
pub fn enabled() -> bool {
    false
}

/// Does nothing: this build shows its windows.
pub fn before_the_app() {}
/// Returns the program that plays each Space's sound, unchanged.
pub fn heard(host: sealedoff_sound_macos::PlayHost) -> Arc<dyn sealedoff_hypervisor::SoundHost> {
    Arc::new(host)
}

/// Does nothing: there is no scene to set.
pub fn prepare(_d: &Arc<Desktop>) -> Result<(), String> {
    Ok(())
}

/// Does nothing: the Spaces of the first run keep their own templates.
pub fn first_run_templates(
    _m: &mut sealedoff_engine::SpaceManager,
    _ids: &[String],
) -> Result<(), String> {
    Ok(())
}

/// Returns `false`: the internet is what it is.
pub fn pretend_offline() -> bool {
    false
}
/// Returns `false`: a build is only slow if it really is.
pub fn pretend_slow() -> bool {
    false
}
/// Returns `false`: a build waits only for what the Mac really lacks.
pub fn pretends(_: sealedoff_engine::jobs::State) -> bool {
    false
}
/// Returns `None`: every build is a real one.
pub fn pretend_build(
    _: &sealedoff_engine::jobs::Jobs,
    _: &sealedoff_engine::jobs::Job,
) -> Option<Result<sealedoff_engine::jobs::End, sealedoff_engine::jobs::State>> {
    None
}

/// Returns `None`: the user chooses the folder with a start-up script.
pub fn pretend_folder() -> Option<Option<std::path::PathBuf>> {
    None
}

/// Does nothing: *Not now* on the terms quits the app in this build.
pub fn note_not_now() {}

/// Returns `false` to a page that asks whether a UI test is running.
#[command]
pub fn test_mode() -> bool {
    false
}

/// Returns `None`: the Mac's own panel asks where to save or open a file.
pub fn pretend_file() -> Option<(
    Option<std::path::PathBuf>,
    sealedoff_platform_macos::files::Place,
)> {
    None
}
/// Returns `None`: the Mac's own panel asks where a Space file is saved.
pub fn pretend_space_file() -> Option<std::path::PathBuf> {
    None
}
/// Returns `None`: the Mac's own panel asks for a VPN's file.
pub fn pretend_vpn_file() -> Option<Option<std::path::PathBuf>> {
    None
}
/// Returns `None`: the Mac's own panel prints.
pub fn pretend_print() -> Option<bool> {
    None
}

/// Agrees to nothing: only the user does.
pub fn agrees(_: &mut sealedoff_engine::SpaceManager) -> Result<(), String> {
    Ok(())
}

/// Stands in for the test's answer to a question before the app changes something: there is none.
pub fn sure(_title: &str, _body: &str) -> Option<bool> {
    None
}

/// Returns `None`: the user's own finger answers when an assistant needs Touch ID.
pub fn finger() -> Option<sealedoff_engine::assistants::Said> {
    None
}
/// Returns `None`: the user answers an assistant's question.
pub fn question(_: &str, _: &str) -> Option<sealedoff_platform_macos::question::Answer> {
    None
}

/// Returns `None`: the microphones are those of the Mac.
pub fn microphones() -> Option<Vec<sealedoff_listen_macos::Microphone>> {
    None
}
/// Returns `None`: the user answers the Mac's sheets about updates.
pub fn updates_answer() -> Option<sealedoff_platform_macos::apps::Ticked> {
    None
}

/// Returns the devices that are really plugged into the Mac.
pub fn devices() -> Arc<dyn sealedoff_hypervisor::DeviceHost> {
    Arc::new(sealedoff_platform_macos::devices::MacDevices::new())
}
/// Only here so that `output.rs` compiles. It is used only while a journey runs.
pub const SPEAKERS: sealedoff_engine::sound::OutputNow = sealedoff_engine::sound::OutputNow {
    id: 1,
    personal: false,
};
/// Returns whether the Mac is really on power.
pub fn on_power() -> bool {
    sealedoff_platform_macos::on_power()
}
/// Returns `false`: this build uses the Mac's network.
pub fn needs_no_network() -> bool {
    false
}

/// Does nothing: nobody asks later what was notified.
pub fn note_notified(_title: &str, _body: &str) {}
/// Does nothing: nobody asks later whether the Mac was kept awake.
pub fn note_awake(_awake: bool) {}
/// Does nothing: nobody asks later how long an app took to open.
pub fn note_launch(_id: &str, _stage: Option<&str>, _ms: u64) {}

/// Gives the app's list of commands, the macro `$handlers`, as it is: the journeys add none.
macro_rules! with_commands {
    ($handlers:ident) => {
        $handlers![]
    };
}
pub(crate) use with_commands;

/// Does nothing: this build copies to the user's clipboard.
pub fn own_clipboard() {}

#[cfg(test)]
mod tests {
    #[test]
    fn the_journeys_are_off_whatever_the_environment_says() {
        std::env::set_var("SEALEDOFF_UI_TEST", "1");
        assert!(!super::enabled());
        assert!(!super::test_mode());
    }
}
