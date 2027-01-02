// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sets up the engine in this program, and lists the commands that an app can call.
//!
//! The engine (`crates/engine`) decides and keeps everything about Spaces. It is one object behind
//! one lock, and it runs in this process. The files in this folder are the way from an app to
//! that object: each has the commands for one subject.
//!
//! How it works:
//! 1. [`run`] starts this program, with the main thread for what the Mac draws.
//! 2. [`set_up`] opens the engine on the state folder, starts the desktop session that shows
//!    Spaces' windows, and then starts everything that watches: the lock guard, the template
//!    keeper, updates, the door for assistants, the menu bar.
//! 3. A command runs its work with [`engine`] or `busy`, off the main thread, and returns a value
//!    or a [`Refused`] that an app can put into words.
//!
//! The files beside this one:
//! - `apps.rs`: opens an app in a Space.
//! - `create.rs`: makes a Space, and changes its look and size.
//! - `errors.rs`: how a failed command is reported.
//! - `kits.rs`: kits.
//! - `lifecycle.rs`: the overview the page draws from, and starting, stopping, restarting and
//!   deleting Spaces.
//! - `lock_guard.rs`: what happens when the Mac locks.
//! - `menu.rs`: the app's menus.
//! - `network.rs`: a Space's way to the internet, its websites and its logs.
//! - `onboarding.rs`: the first run.
//! - `opening.rs`: how a Space opens, and its own password.
//! - `paths.rs`: where the programs, the image and the state folder are, and opening the engine.
//! - `projects.rs`: bringing a project from the Mac into a Space.
//! - `startup.rs`: a Space's start-up script.
//! - `protection.rs`: what may leave a Space or come into it.
//! - `sends.rs`: files on their way between Spaces.
//! - `settings.rs`: the app's own settings.
//! - `snapshots.rs`: snapshots, throwaways, and Spaces that forget.
//! - `templates.rs`: templates, and the keeper that updates them.
//! - `watching.rs`: what runs in a Space now.
//! - `window.rs`: SealedOff's own window.
//!
//! Where it fits:
//! - `lib.rs` calls [`run`]. The page (the Mac app) calls the commands.
//! - Commands about other subjects are in the files beside this folder, such as `jobs.rs` and
//!   `updates.rs`. They are in the same list below.

mod apps;
mod create;
mod errors;
mod firewall;
mod kits;
mod lifecycle;
mod lock_guard;
mod menu;
mod network;
mod onboarding;
mod opening;
mod paths;
mod projects;
mod protection;
mod sends;
mod settings;
mod snapshots;
mod startup;
mod templates;
mod tools;
mod watching;
mod window;

use crate::call::Commands;
use crate::shell::Handle;
use crate::util::blocking;
pub(crate) use apps::{open_staged, open_staged_if};
pub(crate) use create::{appliances_missing, parse_color, prepare_appliances};
pub(crate) use errors::{explain, keyed, Refused, Res};
pub(crate) use lifecycle::{busy, delete_now, open_by, restart_now, start, Mark};
pub(crate) use lifecycle::{unlock_own, unlock_with};
use lock_guard::lock_guard;
use menu::remove_quick_actions;
pub(crate) use network::{csv, downloads_file};
pub(crate) use network::{set_vpn, site_names};
pub(crate) use onboarding::{hide_while_setting_up, prepare_now};
pub(crate) use opening::{
    change_own_password, check_own_password, how_it_opens, own_hint, remove_own_password,
    set_own_password,
};
#[cfg(feature = "ui-test")]
pub(crate) use paths::repo_dir;
pub(crate) use paths::{ask_tool, image_key_path, open_engine, state_dir};
use paths::{shipped, window_app};
use settings::{load_settings, sealed_settings};
pub(crate) use settings::{protecting_settings, Settings};
pub(crate) use snapshots::{restore_now, snapshot_now};
use templates::template_keeper;
pub(crate) use templates::{alone, tokio_sleep};
pub(crate) use watching::may_name;
use watching::{room_watch, sampler};
pub(crate) use window::{and_list, show_main};

use crate::spaces::Busy;
use sealedoff_desktop_macos::Desktop;
use sealedoff_engine::jobs::Jobs;
use sealedoff_engine::{EngineError, SpaceManager};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Everything the app holds while it runs. Every command the page calls gets it.
pub struct App {
    /// The Spaces' windows on this Mac, and the engine with its lock.
    pub desktop: Arc<Desktop>,
    pub(crate) handle: Handle,
    /// What is being done to each Space now, by the Space's id.
    pub(crate) busy: Arc<Mutex<HashMap<String, Busy>>>,
    /// Whether the Spaces' keys are in the Secure Enclave, which asks for Touch ID.
    pub(crate) touch_id: bool,
    /// The app's own settings.
    settings: Arc<Mutex<Settings>>,
    /// The file they are saved in.
    pub(crate) settings_path: PathBuf,
    /// Every template build and other job, in one line.
    pub(crate) jobs: Arc<Jobs>,
    /// The copies of Spaces' data that are being made now.
    pub(crate) copies: Arc<crate::ready::Copies>,
    /// The Space file that the Add sheet shows.
    pub(crate) space_files: Arc<crate::spacefile::SpaceFiles>,
    /// Apps that wait because another app is opening in the same Space, as pairs of Space and app
    /// in the order they were asked for.
    waiting: Arc<Mutex<Vec<(String, String)>>>,
    /// What each running VM uses, sampled once a second.
    pub(crate) monitor: Arc<sealedoff_engine::monitor::Monitor>,
    /// The records that were found untrusted at start, until the page has told the user.
    pub(crate) distrusted: Mutex<Vec<&'static str>>,
    /// The templates of the first run, in the order of its rows. The keeper builds in this order.
    build_order: Mutex<Vec<String>>,
    /// Whether the first-run window was closed and a task waits to notify the user when every Space
    /// is ready.
    watching_setup: std::sync::atomic::AtomicBool,
}

/// Runs `f` with the engine off the main thread, and holds the engine's lock until `f` ends.
///
/// Every click waits for that lock. So a build, a copy or a file in Downloads is prepared in one
/// call, made without the lock, and recorded in another call. Two slow things do stay inside one
/// `f`, because what they were asked for must still hold when they are done. One is a Touch ID
/// prompt, for as long as the user takes (macOS takes it down when the Mac locks, so the lock guard
/// gets its turn). The other is hashing a password, which takes about half a second for a Space's
/// own.
pub(crate) async fn engine<T: Send + 'static>(
    app: &App,
    f: impl FnOnce(&mut SpaceManager) -> Result<T, EngineError> + Send + 'static,
) -> Res<T> {
    let d = app.desktop.clone();
    blocking(move || f(&mut d.engine.lock().unwrap()).map_err(|e| explain(Box::new(e)))).await
}

/// Lists all the commands the page may call.
///
/// The page belongs to the app around the engine, which is not trusted: the engine can't tell what the
/// user pressed from what the app says they pressed. Before a command does something that loosens a
/// protection or loses something, `control/sure.rs` therefore asks the user in the engine's own window.
///
/// What must hold whatever the page says is the engine's to check: Touch ID or a password for a
/// key, the terms before anything is made or started, which Space may do what, and names, sizes and
/// paths. A command takes no path from the page, and what is written as SealedOff's own record is
/// made here from the engine's lines.
///
/// Some questions are asked in a sheet the Mac draws, because the page alone may not decide them:
/// something leaving a Space, a change an assistant asks for, turning updates off, putting them off
/// or undoing one, and *Finish updating*. The ones about updates leave Spaces open to flaws that
/// are already fixed, or close windows, and nothing on the page would show that afterwards.
///
/// The commands for the journeys (typing keys into a Space, reading the state folder, …) are listed
/// in `journeys/`, which is compiled into a `ui-test` build only. A shipped app has none of them,
/// so no script in its window could reach them. `test_mode` is always there and says whether this
/// build runs the journeys.
/// Makes the table of commands from a list of their paths.
macro_rules! commands {
    ($($(#[$m:meta])* $c:path,)*) => {{
        let table = Commands::default();
        $($(#[$m])* let table = table.with::<$c>();)*
        table
    }};
}
macro_rules! handlers {
    ($($journeys:tt)*) => {
        commands![
            lifecycle::overview,
            menu::files_menu,
            menu::files_from_menu,
            crate::alwayson::quit_asked,
            crate::alwayson::window_closing,
            crate::control::assistants,
            crate::control::assistants_set,
            crate::control::assistants_disconnect,
            crate::spacefile::space_file_offer_ended,
            lifecycle::start,
            crate::pause::stop,
            crate::pause::stop_now,
            crate::pause::pause,
            crate::pause::pause_all,
            crate::pause::fresh_read,
            lifecycle::restart,
            crate::pause::stop_all,
            crate::pause::stop_everything,
            apps::open_app,
            apps::stop_waiting,
            apps::switch_to,
            apps::set_app,
            templates::library,
            tools::find_tools,
            tools::add_tools,
            tools::remove_tool,
            tools::empty_service,
            templates::fetch_catalog,
            watching::running,
            watching::space_now,
            watching::window_picture,
            watching::show_window,
            crate::clone::clone_about,
            crate::clone::clone_space,
            snapshots::snapshots,
            snapshots::take_snapshot,
            snapshots::restore_snapshot,
            snapshots::pin_snapshot,
            snapshots::set_retention,
            network::set_allowlist,
            network::set_internet,
            network::recheck_network,
            network::remove_vpn,
            snapshots::new_throwaway,
            snapshots::forget_now,
            sends::sends,
            sends::send_targets,
            sends::send_go,
            sends::send_decline,
            sends::send_cancel,
            sends::send_mode,
            sends::send_show,
            apps::open_files,
            snapshots::set_forgets,
            snapshots::set_links_to_throwaway,
            crate::alwayson::set_keep_running,
            crate::alwayson::quit_now,
            crate::menubar::set_advanced,
            crate::jobs::job_next,
            crate::jobs::job_cancel,
            crate::jobs::job_again,
            crate::jobs::job_put_away,
            crate::jobs::open_when_ready,
            crate::jobs::get_ready,
            crate::jobs::tell,
            templates::change_template,
            kits::kits,
            kits::add_kit,
            kits::remove_kit,
            kits::set_without_asking,
            kits::kit_sites,
            kits::go_back_before_assistant,
            projects::projects,
            projects::project_choose,
            projects::project_all,
            projects::project_go,
            projects::project_stop,
            startup::startup_about,
            startup::startup_choose,
            startup::startup_allow,
            startup::startup_stop,
            startup::startup_remove,
            templates::update_template,
            templates::reset_template,
            templates::undo_template,
            crate::updates::updates,
            crate::updates::updates_check,
            crate::updates::updates_set,
            crate::updates::updates_pause,
            crate::updates::updates_finish,
            crate::addapps::restart_for_apps,
            crate::addapps::put_app_back,
            crate::updates::updates_not_tonight,
            crate::newer::newer_check,
            crate::newer::newer_restart,
            crate::updates::question_show,
            crate::updates::updates_undo,
            crate::updates::updates_row,
            crate::updates::updates_copy,
            templates::duplicate_template,
            templates::rename_template,
            templates::delete_template,
            templates::set_space_template,
            templates::save_space_apps,
            crate::ready::new_template,
            crate::ready::change_ready_template,
            crate::ready::restart_set_up,
            crate::ready::save_set_up,
            crate::ready::throw_away_set_up,
            crate::ready::start_from_template,
            crate::ready::save_space_as_template,
            crate::ready::cancel_copy,
            crate::spacefile::space_file_choose,
            crate::spacefile::space_file_waiting,
            crate::spacefile::space_file_plan,
            crate::spacefile::space_file_forget,
            crate::spacefile::space_file_add,
            crate::spacefile::space_file_save,
            crate::spacefile::space_file_open,
            create::create_space,
            create::create_persona,
            create::set_persona_sites,
            create::open_site,
            sends::send_clean,
            create::create_mac,
            create::set_up_mac,
            create::set_mac_size,
            create::set_space_size,
            create::set_space_language,
            watching::give_more_memory,
            watching::memory_read,
            create::set_look,
            apps::icon,
            settings::settings,
            settings::set_settings,
            settings::set_remember,
            opening::opening,
            opening::set_opens,
            opening::set_own_period,
            opening::ask_own_again,
            lifecycle::delete_space,
            crate::waysin::recovery,
            crate::secrets::master_window,
            crate::secrets::first_password_window,
            crate::secrets::unlock_window,
            crate::secrets::back_window,
            crate::secrets::own_window,
            crate::secrets::vpn_choose,
            crate::secrets::vpn_use,
            crate::secrets::vpn_forget,
            crate::secrets::space_file_unlock,
            crate::waysin::claims,
            crate::waysin::restore_claim,
            crate::waysin::forget_claims,
            crate::waysin::start_fresh,
            crate::waysin::ask_again,
            lifecycle::startup_notes,
            protection::set_protection,
            crate::advanced::rules_view,
            crate::advanced::remove_always_allow,
            crate::advanced::device_rule_stop,
            crate::advanced::all_snapshots,
            crate::advanced::audit,
            crate::advanced::set_audit_keep,
            crate::advanced::save_audit_copy,
            crate::advanced::engine_report,
            crate::advanced::show_state_folder,
            protection::always_allow,
            onboarding::onboarding,
            onboarding::onboarding_step,
            onboarding::onboarding_touch_id,
            onboarding::onboarding_set_up,
            onboarding::onboarding_build,
            onboarding::onboarding_hide,
            network::network,
            network::close_connection,
            network::block_site,
            network::unblock_site,
            network::allow_site,
            network::pause_pihole,
            network::new_tor_path,
            network::save_connection_log,
            network::start_record,
            network::stop_record,
            firewall::firewall,
            firewall::change_rules,
            firewall::set_wall,
            firewall::firewall_again,
            firewall::read_site,
            firewall::read_rule,
            firewall::try_connection,
            firewall::stopped_last,
            firewall::start_capture,
            firewall::stop_capture,
            firewall::captures,
            firewall::clear_capture,
            firewall::save_capture,
            crate::terms::terms,
            crate::terms::terms_text,
            crate::terms::agree_to_terms,
            crate::terms::terms_not_now,
            #[cfg(feature = "dev-log")]
            crate::devlog::dev_log,
            crate::journeys::test_mode,
            $($journeys)*
        ]
    };
}

/// Tells the user that SealedOff can't open, and why, and then ends the program.
fn cannot_start(why: &str) -> ! {
    eprintln!("SealedOff: can't start: {why}");
    if !crate::journeys::enabled() {
        let words = sealedoff_words::Words::load();
        sealedoff_platform_macos::alerts::tell(
            &words.t("start.failed.title", &[]),
            &words.t("start.failed.body", &[("why", why)]),
            &words.t("start.failed.quit", &[]),
        );
    }
    std::process::exit(1)
}

/// Returns the commands that the app may call, with the journeys' own in a build that has them.
pub(crate) fn table() -> Commands {
    crate::journeys::with_commands!(handlers)
}

/// Sets up everything that starts with the app, in the order in which one part needs another. If
/// the engine can't be opened this fails, and [`run`] tells the user.
fn set_up(host: Handle) -> Result<(), Box<dyn std::error::Error>> {
    // The Vault is made by the first run, not here.
    let timed = sealedoff_devlog::span("app", "-", || "open the engine".into());
    let opened = open_engine().map_err(|e| e.to_string());
    timed.end(opened.as_ref().err());
    let (m, touch_id, state) = opened?;
    sealedoff_devlog::follow_consoles(&state.join("logs"));
    if crate::journeys::enabled() {
        crate::journeys::own_clipboard();
        // Somebody using the Mac during a journey must not close the panel that the journey
        // watches.
        #[cfg(feature = "ui-test")]
        sealedoff_platform_macos::tomac::no_hands(true);
    }
    let desktop = Desktop::start(Arc::new(sealedoff_devlog::Lock::new(m)));
    crate::output::follow(desktop.clone(), None);
    // The only program that may open the microphone is this separate app.
    desktop.set_listen_host(Arc::new(sealedoff_listen_macos::Host::new(
        shipped(
            "SealedOff Microphone.app",
            "target/release/SealedOff Microphone.app",
        )?,
        sealedoff_engine::run_dir()?,
    )));
    // Each app of each Space gets its own icon in the Dock.
    desktop.apps_in_the_dock(window_app()?);
    // In a development build, devices can be handed over without the panel
    // (`SEALEDOFF_TRY_DEVICE`).
    #[cfg(debug_assertions)]
    crate::devices::try_from_env(&desktop);
    if crate::journeys::enabled() {
        crate::journeys::prepare(&desktop)?;
    }
    // This lets the engine recognise a Space file made for a newer SealedOff.
    desktop
        .engine
        .lock()
        .unwrap()
        .set_version(crate::shell::VERSION);
    // The settings are read after the records, because what they protect is sealed with them.
    let monitor = desktop.engine.lock().unwrap().monitor();
    let mut distrusted = desktop.engine.lock().unwrap().take_distrusted();
    sampler(monitor.clone());
    room_watch(&desktop);
    let settings_path = state.join("app-settings.json");
    let settings = Arc::new(Mutex::new(sealed_settings(
        load_settings(&settings_path),
        &desktop.engine.lock().unwrap(),
        distrusted.is_empty(),
    )));
    // These records are reported in the same way, but are no sign that anything was tampered with,
    // so the settings above stay as they are.
    distrusted.extend(desktop.engine.lock().unwrap().take_unreadable());
    desktop.hide_details(settings.lock().unwrap().hide_details);
    // The journeys simulate the Mac's lock (`test_mac_lock`): a real one must not disturb them.
    if !crate::journeys::enabled() {
        lock_guard(desktop.clone(), settings.clone());
    }
    // From here on commands can be answered.
    host.manage(App {
        desktop,
        handle: host,
        busy: Arc::default(),
        touch_id,
        settings,
        settings_path,
        jobs: Jobs::new(crate::jobs::online),
        copies: Arc::default(),
        space_files: Arc::default(),
        waiting: Arc::default(),
        monitor,
        distrusted: Mutex::new(distrusted),
        build_order: Mutex::default(),
        watching_setup: Default::default(),
    });
    // New or changed images are hashed now, before a click has to wait for it.
    {
        let desktop = host.state().desktop.clone();
        std::thread::spawn(move || desktop.check_images(None));
    }
    #[cfg(feature = "dev-log")]
    crate::devlog::watch_main_thread(host);
    // The threads and tasks that watch: templates, updates, and the door for assistants.
    template_keeper(host);
    crate::updates::watch(host);
    crate::control::start(host);
    crate::menubar::start(&host);
    // This looks after the Spaces that keep running, and keeps the Mac awake while they do.
    crate::alwayson::start(host, host.state().desktop.clone());
    // Each send brings its sheet forward.
    host.state().desktop.on_send(move |id, forward| {
        // The app comes to the front only if the user asked for the send from where they are
        // working. For a Space in the background, the Dock icon only bounces.
        if forward {
            host.window().show();
        } else {
            host.window().attention(false);
        }
        host.emit("send-request", id);
    });
    if !crate::journeys::enabled() {
        std::thread::spawn(|| {
            remove_quick_actions(&sealedoff_engine::home().join("Library/Services"));
        });
    }
    // Last, because from here on the app can connect.
    crate::door::open(host, table())?;
    Ok(())
}

/// Runs the program from start to end. This returns only when it has ended.
pub fn run() {
    use sealedoff_platform_macos::run::{self, Told};
    // In a development build this logs to .cache/logs/engine.log.
    sealedoff_devlog::start("engine");
    crate::journeys::before_the_app();
    // The Mac's language is taken before any text is shown.
    sealedoff_platform_macos::language::follow_the_mac();
    let host = Handle::first();
    run::ready(move |told| {
        match told {
            // Quitting while a Space keeps running asks first, on the page.
            Told::MayEnd => return crate::alwayson::may_exit(&host),
            Told::OpenedAgain => show_main(&host),
            Told::Ending => clean_up(host),
        }
        true
    });
    if let Err(e) = set_up(host) {
        cannot_start(&e.to_string());
    }
    run::run();
}

/// Stops every Space, so that its VM ends and its key is dropped, and closes both doors. If a newer
/// SealedOff is ready, it then takes this one's place.
fn clean_up(host: Handle) {
    crate::door::close();
    crate::control::quit();
    crate::waysin::clear_copy();
    if let Some(a) = host.try_state() {
        let _ = a.desktop.lock_all();
    }
    crate::newer::install(&host);
    if crate::newer::restarting() {
        // The app starts again from its place, where the newer one is by now.
        host.window().restart();
    } else {
        host.window().quit();
    }
    sealedoff_devlog::finish();
}

/// Ends the program. Main thread only.
pub(crate) fn end(host: Handle) {
    clean_up(host);
    // The app must hear why the program ends. It starts again only once the program is gone.
    crate::door::all_sent(std::time::Duration::from_secs(2));
    std::process::exit(0);
}
