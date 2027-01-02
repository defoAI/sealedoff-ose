// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Gives the journeys what they need inside the app, in a build with the feature `ui-test`.
//!
//! A journey is a test that clicks through the real app, on the real engine and real virtual
//! machines (the Mac app's journeys). It needs help from the app for what the page can't do: to type a
//! key in a Space's window, to read what the Mac shows, or to answer a question that the Mac would
//! ask the user. A release never contains any of this; [`enabled`] says whether a test is running.
//!
//! How it works:
//! 1. [`prepare`] sets the scene before the page loads: the Spaces Work, Personal, Incognito and
//!    the Vault, all built on the template Empty, which needs no network, and each with the check
//!    app turned on.
//! 2. The journeys call the commands `test_…`, which [`with_commands`] adds to the app's own.
//! 3. In a few places the app asks a function here before it asks the Mac or the user. During a
//!    test this function gives the answer; otherwise it returns `None`, and the app goes on as
//!    usual.
//! 4. In others, the app tells a function here what it did (`note_…`), so that a journey can check
//!    it.
//!
//! The files beside this one:
//! - `assistants.rs`: an assistant's connection, and the answers to what it asks.
//! - `files.rs`: files that are sent or saved, Space files, and what is left in the state folder.
//! - `mac.rs`: a made-up Mac: its devices, microphones, speakers, power and network.
//! - `panel.rs`: the menu bar panel, the clipboard, and which app is in front.
//! - `pretend.rs`: made-up builds, and the answers of the Mac's own panels.
//! - `quiet.rs`: a run without windows on the screen and without sound.
//! - `screen.rs`: SealedOff's own window, the terms, and the engine opened again.
//! - `secrets.rs`: the windows in which a password or a key is typed or shown.
//! - `sound.rs`: the speaker and microphone signs on a Space's windows.
//! - `told.rs`: what the app told the user and did.
//! - `updates.rs`: Spaces on older apps, and the questions about updates.
//! - `vms.rs`: the Spaces' virtual machines: locked, killed, and asked from inside.
//! - `windows.rs`: a Space's windows: keys, clicks and what they show.
//!
//! Where it fits:
//! - Started by the Mac app's script for them with `SEALEDOFF_UI_TEST=1`.
//! - `../journeys_off.rs` takes the place of this folder in every other build, with the same
//!   functions doing nothing.

pub(crate) mod assistants;
pub(crate) mod files;
pub(crate) mod mac;
pub(crate) mod panel;
pub(crate) mod pretend;
pub(crate) mod quiet;
pub(crate) mod screen;
pub(crate) mod secrets;
pub(crate) mod sound;
pub(crate) mod told;
pub(crate) mod updates;
pub(crate) mod vms;
pub(crate) mod windows;

use crate::shell::Handle;
pub use assistants::{finger, question, sure};
pub use files::pretend_space_file;
pub use mac::{devices, microphones, needs_no_network, on_power, SPEAKERS};
pub use panel::own_clipboard;
pub use pretend::{
    pretend_build, pretend_file, pretend_folder, pretend_offline, pretend_print, pretend_slow,
    pretends,
};
pub use quiet::{before_the_app, heard};
use sealedoff_command::command;
use sealedoff_desktop_macos::Desktop;
use sealedoff_engine::kinds::Kind;
pub use secrets::pretend_vpn_file;
use std::sync::Arc;
pub use told::{note_awake, note_launch, note_not_now, note_notified};
pub use updates::updates_answer;

/// Gives the app's list of commands, the macro `$handlers`, with the journeys' own commands added.
macro_rules! with_commands {
    ($handlers:ident) => {
        $handlers![
            crate::journeys::screen::test_terms_change,
            crate::journeys::told::test_not_now,
            crate::journeys::quiet::test_quiet,
            crate::journeys::pretend::test_file_panel,
            crate::journeys::files::test_space_file,
            crate::journeys::assistants::test_assistant,
            crate::journeys::assistants::test_sure,
            crate::journeys::assistants::test_assistant_tool,
            crate::journeys::assistants::test_assistants_end,
            crate::journeys::files::test_space_file_saved,
            crate::journeys::updates::test_updates_older,
            crate::journeys::updates::test_updates_answer,
            crate::journeys::updates::test_newer,
            crate::journeys::updates::test_question,
            crate::journeys::updates::test_updates_look,
            crate::journeys::updates::test_update_mark,
            crate::journeys::updates::test_updates_sheet,
            crate::journeys::screen::test_another_mac,
            crate::journeys::screen::test_touch_id,
            crate::journeys::panel::test_paste,
            crate::journeys::test_onboarding,
            crate::journeys::told::test_notified,
            crate::journeys::told::test_notification_click,
            crate::journeys::screen::test_window_visible,
            crate::journeys::screen::test_reopen,
            crate::journeys::test_network,
            crate::journeys::windows::test_frame_tag,
            crate::journeys::vms::test_probe,
            crate::journeys::test_report,
            crate::journeys::test_done,
            crate::journeys::windows::test_shortcut,
            crate::journeys::panel::test_to_mac,
            crate::journeys::panel::test_go_to_mac,
            crate::journeys::panel::test_front,
            crate::journeys::panel::test_come_back,
            crate::journeys::panel::test_go_to_finder,
            crate::journeys::panel::test_card_press,
            crate::journeys::panel::test_icon_click,
            crate::journeys::panel::test_panel,
            crate::journeys::files::test_folder_arrived,
            crate::journeys::vms::test_lock_with_a_dead_vm,
            crate::journeys::panel::test_panel_cost,
            crate::journeys::panel::test_panel_press,
            crate::journeys::panel::test_panel_slide,
            crate::journeys::panel::test_panel_picture,
            crate::journeys::secrets::test_secret,
            crate::journeys::secrets::test_secret_type,
            crate::journeys::secrets::test_secret_press,
            crate::journeys::secrets::test_new_key,
            crate::journeys::secrets::test_change_password,
            crate::journeys::secrets::test_read_key,
            crate::journeys::secrets::test_vpn_file,
            crate::journeys::sound::test_speaker,
            crate::journeys::sound::test_speaker_press,
            crate::journeys::mac::test_output,
            crate::journeys::mac::test_microphones,
            crate::journeys::mac::test_devices,
            crate::journeys::sound::test_mic_chips,
            crate::journeys::panel::test_mac_copy,
            crate::journeys::panel::test_ask,
            crate::journeys::windows::test_pixels,
            crate::journeys::windows::test_click,
            crate::journeys::windows::test_pixel_at,
            crate::journeys::windows::test_windows,
            crate::journeys::windows::test_dock,
            crate::journeys::vms::test_mac_lock,
            crate::journeys::files::test_send_pace,
            crate::journeys::told::test_launch_log,
            crate::journeys::windows::test_frame,
            crate::journeys::windows::test_close,
            crate::journeys::windows::test_key,
            crate::journeys::files::test_state_mentions,
            crate::journeys::files::test_finder_send,
            crate::journeys::windows::test_close_last,
            crate::journeys::windows::test_check_file,
            crate::journeys::windows::test_scripts,
            crate::journeys::files::test_named_arrived,
            crate::journeys::windows::test_language,
            crate::journeys::files::test_room,
            crate::journeys::windows::test_shift_shortcut_last,
            crate::journeys::files::test_open_files_at,
            crate::journeys::files::test_downloads,
            crate::journeys::vms::test_kill_vm,
            crate::journeys::screen::test_quit_request,
            crate::journeys::pretend::test_pretend,
            crate::journeys::test_only,
            crate::journeys::told::test_told_click,
            crate::journeys::told::test_awake,
        ]
    };
}
pub(crate) use with_commands;

/// The app id of the check app, `crates/guest-check`, which is in every Space image. It counts the
/// keys, clicks and pastes it gets.
pub const CHECK_APP: &str = "dev.sealedoff.probe-client";

/// Returns whether the app was started for a UI test (`SEALEDOFF_UI_TEST=1`).
pub fn enabled() -> bool {
    std::env::var("SEALEDOFF_UI_TEST").as_deref() == Ok("1")
}

/// Sets the scene for the journeys: agrees to the terms, makes the Spaces and builds their
/// template.
///
/// Afterwards, questions about pastes and files are answered with yes. For the journey through the
/// first run it makes nothing.
pub fn prepare(d: &Arc<Desktop>) -> Result<(), String> {
    let mut m = d.engine.lock().unwrap();
    // The first-run journey begins with nothing at all, not even a password or a Vault. Its Spaces
    // are put on Empty when they are made ([`first_run_templates`]), and its own page then builds
    // that template.
    if onboarding() {
        drop(m);
        return answer_and_keep_downloads(d);
    }
    // Every other journey starts as for a returning user: the terms are agreed ([`agrees`]) and the
    // Vault is there. The first run would also ask for the key of a new state folder, so that is done
    // here.
    // Nothing is made before the terms are agreed, and the app that has them is not here yet. So these
    // stand in for them until it connects and its own are agreed too.
    let stand_in =
        sealedoff_engine::terms::Terms::new("2000-01-01", "2000-01-01", "terms", "privacy")
            .map_err(|e| e.to_string())?;
    m.set_terms(stand_in);
    agrees(&mut m)?;
    m.ask().map_err(|e| e.to_string())?;
    m.first_run().map_err(|e| e.to_string())?;
    // Incognito is needed too, because throwaways start like it and then have the check app as
    // well.
    for kind in [Kind::Work, Kind::Personal, Kind::Incognito] {
        let id = kind.defaults().name.to_lowercase();
        if m.space(&id).is_none() {
            m.create_on(kind, None, "empty")
                .map_err(|e| e.to_string())?;
        }
        m.set_app(&id, CHECK_APP, true).map_err(|e| e.to_string())?;
    }
    // The first run put the Vault on the template Passwords, whose app is a long download. On Empty
    // it can be built and opened here, so that a journey can check that it has no network at all.
    let vaults: Vec<String> = m
        .spaces()
        .filter(|r| r.airgapped() && r.template.as_deref() == Some("passwords"))
        .map(|r| r.id.clone())
        .collect();
    for id in vaults {
        m.set_space_template(&id, "empty")
            .map_err(|e| e.to_string())?;
        m.set_app(&id, CHECK_APP, true).map_err(|e| e.to_string())?;
    }
    drop(m);
    build_empty(d)
}

/// Returns whether this is the journey through the first run (`SEALEDOFF_UI_ONBOARDING=1`).
pub fn onboarding() -> bool {
    enabled() && std::env::var("SEALEDOFF_UI_ONBOARDING").as_deref() == Ok("1")
}

/// Tells the page whether this is the journey through the first run.
#[command]
pub fn test_onboarding() -> bool {
    onboarding()
}

/// Puts the Spaces `ids`, which the first run has just made, on the template Empty, which builds
/// without the network. Does nothing in any other journey.
///
/// A small VM between a Space and the internet, such as Tor for Private, keeps its own template,
/// which is built only with `SEALEDOFF_UI_TEST_NETWORK=1`.
pub fn first_run_templates(
    m: &mut sealedoff_engine::SpaceManager,
    ids: &[String],
) -> Result<(), String> {
    if !onboarding() {
        return Ok(());
    }
    for id in ids {
        if m.space(id).and_then(|r| r.template.as_deref()) != Some("empty") {
            m.set_space_template(id, "empty")
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Returns which journeys to run (`SEALEDOFF_UI_ONLY`): those whose name contains this text, or one
/// of several with `|` between them. A text that begins with `!` leaves such journeys out. Empty
/// means all.
#[command]
pub fn test_only() -> String {
    std::env::var("SEALEDOFF_UI_ONLY").unwrap_or_default()
}

/// Builds the template Empty if a Space needs it and it is not built yet, and then sets the answers
/// for questions.
fn build_empty(d: &Arc<Desktop>) -> Result<(), String> {
    let mut m = d.engine.lock().unwrap();
    if m.templates_to_build().iter().any(|t| t == "empty") {
        let job = m
            .prepare_build("empty", Default::default())
            .map_err(|e| e.to_string())?;
        match job.run() {
            Ok(b) => {
                m.commit_build(b).map_err(|e| e.to_string())?;
            }
            Err(e) => {
                m.build_failed("empty", &e);
                return Err(e.to_string());
            }
        }
    }
    drop(m);
    answer_and_keep_downloads(d)
}

/// Has questions about pastes and files answered with yes, and keeps files sent to the Mac in the
/// state folder.
fn answer_and_keep_downloads(d: &Arc<Desktop>) -> Result<(), String> {
    d.set_auto_answer(Some(true));
    // Files that are sent to the Mac never reach the user's real Downloads folder.
    std::env::set_var(
        "SEALEDOFF_DOWNLOADS",
        crate::engine::state_dir().join("Downloads"),
    );
    Ok(())
}

/// Returns whether a UI test is running, to a page that asks.
#[command]
pub fn test_mode() -> bool {
    enabled()
}

/// Tells the journeys whether they may use the internet (`SEALEDOFF_UI_TEST_NETWORK=1`). Those that
/// fetch the list of apps or install an app take minutes, so they run only when asked for.
#[command]
pub fn test_network() -> bool {
    enabled() && std::env::var("SEALEDOFF_UI_TEST_NETWORK").as_deref() == Ok("1")
}

/// Agrees to the terms of the app that connects, for every journey but the first run, which has a test
/// of its own for them.
pub fn agrees(m: &mut sealedoff_engine::SpaceManager) -> Result<(), String> {
    if !enabled() || onboarding() || !m.terms_standing().needed() {
        return Ok(());
    }
    let t = m.terms().cloned().ok_or("no terms")?;
    let shown = sealedoff_engine::terms::Shown {
        version: t.version,
        terms_sha256: t.terms_sha256,
        privacy_sha256: t.privacy_sha256,
    };
    m.agree_to_terms(&shown, "journeys", "en")
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Prints one line of a journey's result, which the Mac app's script for them reads.
#[command]
pub fn test_report(line: String) {
    println!("journeys: {line}");
}

/// Prints whether all journeys passed, and ends the app with that result.
#[command]
pub fn test_done(handle: Handle, ok: bool) {
    println!("journeys: {}", if ok { "PASSED" } else { "FAILED" });
    // The app ends with this program. It gets a moment to read that.
    handle.window().quit();
    std::thread::sleep(std::time::Duration::from_millis(300));
    std::process::exit(if ok { 0 } else { 1 });
}
