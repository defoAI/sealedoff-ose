// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Connects SealedOff to macOS: windows, the keyboard, the clipboard, files, devices, notifications
//! and the lock.
//!
//! Everything here that needs AppKit or another framework of Apple's is written in Objective-C, in
//! a `.m` file, and has a Rust file or a part of this one as its caller. The rest of SealedOff
//! calls only the Rust side. On another system than macOS the crate is empty.
//!
//! This file itself holds the small calls that need no file of their own:
//! - the lock: [`watch_locks`] reports the moments at which the Spaces that ask before they open
//!   must close (SE-4). These are the screen locking, the Mac going to sleep and the user switching
//!   to another account. The displays going dark is not one of them, and neither is the Mac being
//!   idle;
//! - notifications: [`notify`] and [`on_notification`];
//! - a Space that keeps running: [`set_login_item`], [`KeepAwake`], [`on_power`] and
//!   [`session_ending`].
//!
//! Where it fits:
//! - `crates/desktop-macos` uses this crate to show Spaces, and so do the app (the Mac app) and
//!   the developer's CLI (`crates/cli`).
//! - The lock is watched by the app's `engine/lock_guard.rs`, notifications are posted by its
//!   `notify.rs`, and a Space is kept running by its `alwayson.rs`.
//!
//! # The files
//!
//! The windows of a Space's apps:
//! - `apps/`: gives each app of each Space a process of its own, and tells it what to draw.
//! - `helper.rs`, `windowapp.m`: that process, `sealedoff-window` (`bin/sealedoff-window.rs`).
//! - `wire.rs`: the messages between SealedOff and that process.
//! - `windowhost.rs`, `windowhost.m`, `guestview.h`: the windows themselves, in whichever process
//!   shows them.
//! - `memory.rs`: a Space's display memory, mapped for reading.
//! - `front.m`: which app is in front, and how one of ours hands that place to another.
//! - `typing.rs`, `typing.m`: the Mac's input methods and keyboard layouts.
//!
//! The menu bar and the clipboard:
//! - `tomac.rs`, `card.m`, `cardview.h`: the line and the card that ask about a Space's copied
//!   text.
//! - `panel.rs`, `panel.m`: the rest of the menu bar panel, around that card.
//! - `run.rs`, `run.m`: the engine's run loop, the menu bar icon, and the app around it.
//! - `statusicon.m`: the direction the app's windows run in.
//! - `clipboard.rs`, `clipboard.m`: the Mac's clipboard.
//!
//! What the user is asked and told:
//! - `alerts.rs`, `alerts.m`: questions in an alert, one at a time.
//! - `question.rs`, `question.m`: a question that stops nothing else, for an assistant's request.
//! - `secret.rs`, `secret.m`: the window in which a password or a key is typed or read.
//! - `notify.m`: notifications, called from this file.
//!
//! The Mac around it:
//! - `files.rs`, `files.m`: the panels to open and save files, and the Bin.
//! - `devices.rs`, `devices.m`: USB devices handed to a Space.
//! - `services.rs`, `services.m`: Finder's *Send to a Space…*.
//! - `language.rs`: the user's languages, region and time zone.
//! - `lockwatch.m`, `alwayson.m`: the lock, the login item, sleep and power, called from this file.
//!
//! Helpers:
//! - `cstr.rs`: text on its way to C and back.
//! - `quiet.rs`, `quiet.m`, `quiet.h`: tests that put nothing on the screen.
//!
//! # Interfaces of macOS that are not public
//!
//! Each is marked where it is used. This is what stops working if a version of macOS leaves one
//! out:
//! - `sandbox_init` with a profile of our own (`windowapp.m`): no window process runs, and the app
//!   draws the windows itself.
//! - `_LSSetApplicationInformationItem` (`windowapp.m`): an app's window process is called
//!   "SealedOff Window" in the Dock.
//! - `processInputKeyBindings:` (`typing.m`): 英数 and かな on a Japanese keyboard do nothing.
//! - The class name `StatusBarWindow` (`card.m`, `statusicon.m`): the panel opens at the top right
//!   and not under the icon, and the icon has no spoken name.
//! - `NSForceRightToLeftWritingDirection` and `AppleTextDirection` (`statusicon.m`): windows run
//!   left to right in a language that does not.
//! - `com.apple.screenIsLocked` (`lockwatch.m`): the screen's lock alone closes nothing; sleep and
//!   a change of user still do.
//! - `CGSSessionScreenIsLocked` (`lockwatch.m`): the Mac is taken for unlocked where that is asked.
//! - `UsbExclusiveOwner` (`devices.m`): a device that a Space has reads as the Mac's.
//!
//! # Threads and text
//!
//! AppKit may be used on the main thread only. A function that must be called there says so in its
//! comment; every other one goes there by itself. A function that waits for the main thread must be
//! called without holding a lock that the main thread may wait for.
//!
//! Text for C goes through `cstr.rs`, and text from C is wiped as it is freed. The wiping is best
//! effort: AppKit and the clipboard keep copies of their own.

/// Prints that this program has the self-tests' hooks: key presses, clicks and answers that no user
/// made.
///
/// Such a program calls this as it starts. `scripts/engine-app.sh` refuses to ship a program that
/// contains these words.
#[cfg(feature = "self-test")]
pub fn say_self_test() {
    eprintln!("SealedOff: built with the self-tests' hooks");
}

#[cfg(target_os = "macos")]
mod mac {
    use crate::cstr::cstr;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Mutex, OnceLock};

    /// A moment at which the Spaces that ask before they open must close (SE-4).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LockEvent {
        /// The screen was locked.
        ScreenLocked,
        /// The Mac is about to sleep, and waits for [`sleep_may_proceed`].
        SystemSleep,
        /// The user switched to another account on this Mac.
        SessionResigned,
    }

    /// One sender for each caller of [`watch_locks`].
    static SENDERS: OnceLock<Mutex<Vec<Sender<LockEvent>>>> = OnceLock::new();

    /// Passes an event from `lockwatch.m` to every watcher, and forgets the watchers that are gone.
    extern "C" fn on_event(code: i32) {
        let event = match code {
            1 => LockEvent::ScreenLocked,
            2 => LockEvent::SystemSleep,
            _ => LockEvent::SessionResigned,
        };
        if let Some(list) = SENDERS.get() {
            list.lock().unwrap().retain(|tx| tx.send(event).is_ok());
        }
    }

    /// Returns a stream of lock events. Watching starts with the first call.
    pub fn watch_locks() -> Receiver<LockEvent> {
        let (tx, rx) = channel();
        SENDERS
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap()
            .push(tx);
        // `call_once` blocks a second caller too, so nobody returns before the watcher is
        // registered and sleep is held.
        static WATCHING: std::sync::Once = std::sync::Once::new();
        WATCHING.call_once(|| so_lock_watch(on_event));
        rx
    }

    /// Tells the Mac that it may sleep now.
    ///
    /// After a [`LockEvent::SystemSleep`] the Mac waits up to 20 seconds for this call. Call it
    /// when the Spaces are locked, or at once when there is nothing to lock.
    pub fn sleep_may_proceed() {
        so_sleep_may_proceed()
    }

    /// Returns whether the Mac waits for [`sleep_may_proceed`] before it sleeps. True once
    /// [`watch_locks`] has registered for it.
    #[cfg(feature = "self-test")]
    pub fn sleep_is_held() -> bool {
        so_sleep_held() != 0
    }

    /// Returns whether the Mac's screen is locked now.
    ///
    /// This asks the window server. The notification of a lock can be posted by any program, so it
    /// is no proof.
    pub fn screen_is_locked() -> bool {
        so_screen_is_locked() != 0
    }

    /// Does the same as [`watch_locks`], but listens for a screen lock under a name of this
    /// process's own.
    ///
    /// A test posts it with [`post_screen_locked_for_test`]. No other program on the Mac is told of
    /// a lock.
    #[cfg(feature = "self-test")]
    pub fn watch_locks_for_test() -> Receiver<LockEvent> {
        static NAMED: std::sync::Once = std::sync::Once::new();
        // SAFETY: called once, and before anything watches.
        NAMED.call_once(|| unsafe { so_own_screen_lock_name() });
        watch_locks()
    }

    /// Posts "the screen was locked" as macOS does, under the name [`watch_locks_for_test`] listens
    /// for.
    #[cfg(feature = "self-test")]
    pub fn post_screen_locked_for_test() {
        so_post_screen_locked()
    }

    /// What became of a notification posted with [`notify`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum NotifyEvent {
        /// The user clicked it.
        Clicked,
        /// Notifications are off for SealedOff, or macOS refused it.
        NotAllowed,
    }

    /// The function that [`on_notification`] was given.
    type OnNotify = Mutex<Option<fn(&str, NotifyEvent)>>;
    static ON_NOTIFY: OnceLock<OnNotify> = OnceLock::new();

    /// Passes a click or a refusal from `notify.m` on, with the notification's `id`.
    extern "C" fn on_notify(code: i32, id: *const std::ffi::c_char) {
        let f = ON_NOTIFY.get().and_then(|m| *m.lock().unwrap());
        if let Some(f) = f {
            // SAFETY: `notify.m` gives a C string that outlives this call.
            let id = unsafe { std::ffi::CStr::from_ptr(id) }.to_string_lossy();
            f(
                &id,
                if code == 1 {
                    NotifyEvent::Clicked
                } else {
                    NotifyEvent::NotAllowed
                },
            );
        }
    }

    /// Sets the function that is called when a notification is clicked or refused, with the
    /// notification's `id`.
    ///
    /// Call it once, before the first notification is posted.
    pub fn on_notification(then: fn(&str, NotifyEvent)) {
        *ON_NOTIFY.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(then);
    }

    /// Posts a local notification, in place of an older one with the same `id`.
    ///
    /// It has one button named `action`, which does what a click does; an empty `action` means no
    /// button. Returns false when macOS cannot show a notification here, as in a development build
    /// that runs outside an app bundle.
    pub fn notify(id: &str, title: &str, body: &str, action: &str) -> bool {
        let (i, t, b, a) = (cstr(id), cstr(title), cstr(body), cstr(action));
        // SAFETY: C strings that outlive the call, which copies them.
        unsafe { so_notify(i.as_ptr(), t.as_ptr(), b.as_ptr(), a.as_ptr(), on_notify) != 0 }
    }

    /// Whether SealedOff is registered as a login item, as macOS reports it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LoginItem {
        /// SealedOff does not open at login.
        Off,
        /// SealedOff opens at login.
        On,
        /// Registered, waiting for the user's approval in System Settings › General › Login Items.
        NeedsApproval,
        /// No app bundle (a development build): nothing to register.
        NoBundle,
    }

    /// Turns a number from `alwayson.m` into a [`LoginItem`]. Returns `None` for a number that
    /// means failure.
    fn login_item(code: i32) -> Option<LoginItem> {
        match code {
            0 => Some(LoginItem::Off),
            1 => Some(LoginItem::On),
            2 => Some(LoginItem::NeedsApproval),
            3 => Some(LoginItem::NoBundle),
            _ => None,
        }
    }

    /// Returns whether SealedOff opens at login. A state that macOS does not explain counts as off.
    pub fn login_item_state() -> LoginItem {
        login_item(so_login_item_status()).unwrap_or(LoginItem::Off)
    }

    /// Makes SealedOff open at login, or stops that. Returns the new state, or `None` when macOS
    /// refused the change.
    pub fn set_login_item(on: bool) -> Option<LoginItem> {
        login_item(so_login_item_set(on as i32))
    }

    /// Keeps the Mac from falling asleep by itself for as long as this value exists.
    ///
    /// The display may still go dark, unless [`KeepAwake::hold_display`] made it, and closing the
    /// lid still puts the Mac to sleep.
    pub struct KeepAwake(u32);

    impl KeepAwake {
        /// Keeps the Mac awake. `reason` is shown by macOS's own tools. Returns `None` when macOS
        /// refused.
        pub fn hold(reason: &str) -> Option<KeepAwake> {
            Self::held(reason, false)
        }

        /// Keeps the Mac and its display awake. A dark display can be followed by the lock, which
        /// would end a call.
        pub fn hold_display(reason: &str) -> Option<KeepAwake> {
            Self::held(reason, true)
        }

        /// Asks macOS for the assertion, for the display as well when `display` is true.
        fn held(reason: &str, display: bool) -> Option<KeepAwake> {
            let r = cstr(reason);
            // SAFETY: a C string that outlives the call, which copies it.
            match unsafe { so_awake_hold(r.as_ptr(), display.into()) } {
                0 => None,
                id => Some(KeepAwake(id)),
            }
        }
    }

    impl Drop for KeepAwake {
        fn drop(&mut self) {
            so_awake_release(self.0)
        }
    }

    /// Returns whether the Mac is plugged in. A Mac without a battery always is.
    pub fn on_power() -> bool {
        so_on_power() != 0
    }

    /// Returns for how many seconds nobody has touched this Mac.
    pub fn idle_seconds() -> u64 {
        // The cast turns a negative number, or one that is no number, into 0.
        so_idle_seconds() as u64
    }

    /// Brings another running copy of this app to the front. Returns whether there was one.
    pub fn other_copy_to_front() -> bool {
        so_other_copy_to_front() != 0
    }

    /// Returns whether the user is logging out, restarting or shutting down. Quitting must not wait
    /// for a question then.
    ///
    /// Watching starts with the first call.
    pub fn session_ending() -> bool {
        static WATCHING: std::sync::Once = std::sync::Once::new();
        WATCHING.call_once(|| so_watch_session_end());
        so_session_ending() != 0
    }

    // SAFETY: `lockwatch.m`'s, `notify.m`'s and `alwayson.m`'s, with their types. A `safe` one
    // takes no pointer it could use wrongly, and may be called from any thread.
    unsafe extern "C" {
        safe fn so_login_item_status() -> i32;
        safe fn so_login_item_set(on: i32) -> i32;
        fn so_awake_hold(reason: *const std::ffi::c_char, display: i32) -> u32;
        safe fn so_awake_release(id: u32);
        safe fn so_on_power() -> i32;
        safe fn so_idle_seconds() -> f64;
        safe fn so_watch_session_end();
        safe fn so_other_copy_to_front() -> i32;
        safe fn so_session_ending() -> i32;
        fn so_notify(
            identifier: *const std::ffi::c_char,
            title: *const std::ffi::c_char,
            body: *const std::ffi::c_char,
            action: *const std::ffi::c_char,
            cb: extern "C" fn(i32, *const std::ffi::c_char),
        ) -> i32;
        safe fn so_lock_watch(cb: extern "C" fn(i32));
        safe fn so_sleep_may_proceed();
        #[cfg(feature = "self-test")]
        safe fn so_sleep_held() -> i32;
        #[cfg(feature = "self-test")]
        fn so_own_screen_lock_name();
        #[cfg(feature = "self-test")]
        safe fn so_post_screen_locked();
        safe fn so_screen_is_locked() -> i32;
    }
}

#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(target_os = "macos")]
pub mod alerts;
#[cfg(target_os = "macos")]
pub mod apps;
#[cfg(target_os = "macos")]
mod clipboard;
#[cfg(target_os = "macos")]
mod cstr;
#[cfg(target_os = "macos")]
pub mod devices;
#[cfg(target_os = "macos")]
pub mod files;
#[cfg(target_os = "macos")]
mod guard;
#[cfg(target_os = "macos")]
pub mod helper;
#[cfg(target_os = "macos")]
pub mod language;
#[cfg(target_os = "macos")]
mod memory;
#[cfg(target_os = "macos")]
mod panel;
#[cfg(target_os = "macos")]
pub mod question;
#[cfg(all(target_os = "macos", feature = "self-test"))]
pub mod quiet;
#[cfg(target_os = "macos")]
pub mod run;
#[cfg(target_os = "macos")]
pub mod secret;
#[cfg(target_os = "macos")]
pub mod services;
#[cfg(target_os = "macos")]
pub mod tomac;
#[cfg(target_os = "macos")]
mod typing;
pub mod volumes;
#[cfg(target_os = "macos")]
pub mod windowhost;
#[cfg(target_os = "macos")]
mod wire;
