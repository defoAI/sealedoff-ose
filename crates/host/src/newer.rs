// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps SealedOff itself up to date.
//!
//! How it works:
//! 1. Once a day the engine fetches one small file from SealedOff's website, over HTTPS: the
//!    release note. The request says nothing about the user, the Mac or this version. The website
//!    sees the Mac's internet address, as it does with any visitor.
//! 2. The note counts only if it is signed with the update key, whose public half is in this app.
//!    So whoever controlled the website could at most keep a new version from the user, and not for
//!    long: a note ends, and then the Updates page says that nothing could be learned.
//! 3. A version that is higher than this one is fetched and checked (`renew.rs`). Nothing is
//!    closed for it.
//! 4. It takes this one's place when SealedOff is quit, or when the user presses *Restart to
//!    update*. If Spaces run or are paused, the Mac asks first. A version with new terms waits for
//!    that press. So does every version while a Space is paused, because what was open in it might
//!    not come back under another version.
//! 5. As the new version starts, the old one is deleted.
//!
//! Nothing is asked before the terms are agreed. While the user has updates turned off or paused,
//! this happens only when they check for updates themselves.
//!
//! Where it fits:
//! - `updates.rs` calls [`look`] once a minute and when the user checks ([`newer_check`]), and shows
//!   [`view`]. Updates of the apps in Spaces are its own: none of this waits for them.
//! - `engine/mod.rs` calls [`install`] as the program ends.

use crate::renew::{self, Renewal, Why};
use crate::shell::{Handle, Shared};
use crate::util::unix_now;
use sealedoff_command::command;
use sealedoff_desktop_macos::{Desktop, Strings};
use sealedoff_image::release::{self, Not};
use sealedoff_image::{ImageError, VerifyingKey};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where the release note is. The website is published with it.
const WHERE: &str = "https://sealedoff.app/update.json";
/// How often it is looked at, and how soon again when that did not work.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const AGAIN: Duration = Duration::from_secs(60 * 60);

/// How SealedOff's own version stands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Standing {
    /// There is nothing to say.
    Quiet,
    /// This newer version is being fetched.
    Fetching(String),
    /// This newer version is checked, and can take this one's place.
    Ready {
        version: String,
        /// Its terms are new, so it waits for the user.
        terms: bool,
        /// When its release note ends. After that it is not installed.
        ends: u64,
        new: Renewal,
    },
    /// There is this newer version, but it could not be fetched yet. It is tried again.
    Waiting(String),
    /// There is this newer version, but it needs a newer macOS.
    NeedsMac(String),
    /// There is this newer version, but this app may not replace itself where it is.
    Yours(String),
    /// What arrived was not from us.
    Refused,
}

/// What is known of the last look for a newer version since SealedOff started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Look {
    /// There was none, or what it found is in [`Standing`].
    None,
    /// It is under way.
    Checking,
    /// It found that this version is the newest.
    Newest,
    /// Nothing could be learned.
    Failed,
}

static LOOK: Mutex<Look> = Mutex::new(Look::None);

/// Notes what is known of the last look.
fn looked(is: Look) {
    *LOOK.lock().unwrap_or_else(|e| e.into_inner()) = is;
}

/// When to look next, and how things stand.
static STATE: Mutex<(Option<Instant>, Standing)> = Mutex::new((None, Standing::Quiet));
/// Set when the user pressed *Restart to update*.
static RESTART: AtomicBool = AtomicBool::new(false);
/// Held by the one look that runs.
static LOOKING: Mutex<()> = Mutex::new(());
/// Held for a moment while the version that is ready is exchanged with another one, or put in place.
/// So nothing is deleted there meanwhile.
static WORKS: Mutex<()> = Mutex::new(());
/// No release note is older than this one, in seconds since 1970: 30 December 2026. It counts when
/// the record of what was seen is missing.
const FIRST_NOTE: u64 = 1_798_588_800;

/// Returns how things stand.
fn standing() -> Standing {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).1.clone()
}

/// Notes how things stand now. Returns whether that is news.
fn now(is: Standing) -> bool {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let news = s.1 != is;
    s.1 = is;
    news
}

/// Sets when to look next.
fn next(after: Duration) {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).0 = Some(Instant::now() + after);
}

/// Returns the folder in which a newer version is made ready.
fn folder() -> PathBuf {
    crate::engine::state_dir().join("update")
}

/// The keys that may sign a release note: the one in use and its spare. They are part of the program,
/// so its signature covers them.
const KEYS: &str = include_str!("../../../release/update.pub");

/// Returns the keys that may sign a release note. A development build has none, so it never replaces
/// itself with a release.
fn keys() -> Vec<VerifyingKey> {
    if cfg!(debug_assertions) {
        return Vec::new();
    }
    sealedoff_image::parse_public_keys(KEYS).unwrap_or_default()
}

/// Deletes what the last update left behind, but for a higher version that waits for its user, and notes in the Audit log if this version is new here.
/// Called once this version has started.
pub(crate) fn started(d: &Desktop) {
    let _looking = LOOKING.lock().unwrap_or_else(|e| e.into_inner());
    let here = release::version(crate::shell::VERSION).unwrap_or_default();
    if let Err(e) = renew::tidy(&folder(), here) {
        eprintln!("SealedOff: the last update's folder: {e}");
    }
    let m = d.engine.lock().unwrap();
    if m.version_is_new(crate::shell::VERSION) {
        m.note_update("feed.update.self", None);
    }
}

/// Looks for a newer version if it is time or the user `asked`, and makes it ready. Calls `changed`
/// whenever there is something new to show.
///
/// This waits for the network and can take minutes, so it must not run on the main thread or with
/// a lock held.
pub(crate) fn look(d: &Desktop, asked: bool, changed: impl Fn()) {
    let Ok(_looking) = LOOKING.try_lock() else {
        return;
    };
    let due = STATE.lock().unwrap_or_else(|e| e.into_inner()).0;
    if !asked && due.is_some_and(|at| Instant::now() < at) {
        return;
    }
    next(AGAIN);
    // One whose note has ended is not installed any more, so it is not offered either.
    if matches!(standing(), Standing::Ready { ends, .. } if unix_now() >= ends) {
        now(Standing::Quiet);
        changed();
    }
    let keys = keys();
    if keys.is_empty() {
        // A development build can't tell. It says so only to somebody who asks.
        if asked {
            looked(Look::Failed);
            changed();
        }
        return;
    }
    looked(Look::Checking);
    changed();
    let time = unix_now();
    let refused = |why: String| {
        eprintln!("SealedOff: an update was refused: {why}");
        looked(Look::None);
        if now(Standing::Refused) {
            let m = d.engine.lock().unwrap();
            m.note_update("feed.update.selfRefused", None);
        }
        changed();
    };
    let not_known = || {
        d.engine.lock().unwrap().newer_not_known(time);
        looked(Look::Failed);
        changed();
    };
    let note = match renew::note(WHERE).map(|f| release::read(&f, &keys)) {
        Some(Ok(note)) => note,
        Some(Err(ImageError::BadSignature)) => return refused("the note's signature".into()),
        // No internet, or the page of a network that wants a sign-in first.
        _ => return not_known(),
    };
    let here = release::version(crate::shell::VERSION).unwrap_or_default();
    let seen = d.engine.lock().unwrap().newer_seen().0.max(FIRST_NOTE);
    let offers = note.offers(here, seen, time);
    if offers == Err(Not::Current) {
        return not_known();
    }
    d.engine.lock().unwrap().set_newer_seen(note.issued, time);
    let runs = renew::macos().is_some_and(|has| release::macos_is_enough(&has, &note.macos));
    let version = note.version.clone();
    if offers.is_err() || !runs {
        next(EVERY);
        let is = match offers {
            Err(_) => Standing::Quiet,
            Ok(()) => Standing::NeedsMac(version),
        };
        looked(match is {
            Standing::Quiet => Look::Newest,
            _ => Look::None,
        });
        now(is);
        return changed();
    }
    looked(Look::None);
    let before = match standing() {
        Standing::Ready {
            version: v,
            terms,
            new,
            ..
        } if v == version => {
            // The same version under a later note, which is good for longer.
            now(Standing::Ready {
                version,
                terms: terms || note.terms,
                ends: note.ends,
                new,
            });
            next(EVERY);
            return changed();
        }
        // A lower one that is ready stays so until this one is. A higher one was withdrawn.
        Standing::Ready { version: v, .. } if release::version(&v) < release::version(&version) => {
            Some(v)
        }
        _ => None,
    };
    // One that could not be put in place is not fetched again and again.
    let failed = !asked && d.engine.lock().unwrap().newer_failed(&version);
    if failed || renew::place(&crate::engine::state_dir()).is_none() {
        next(EVERY);
        now(Standing::Yours(version));
        tell(d, &note.version, "newer.title", "newer.body");
        return changed();
    }
    if before.is_none() {
        now(Standing::Fetching(version.clone()));
        changed();
    }
    let dir = folder().join(&version);
    let got = match renew::kept(&note, &dir) {
        Some(new) => Ok(new),
        None => renew::get(&note, &dir),
    };
    match got {
        Ok(new) => {
            next(EVERY);
            let works = WORKS.lock().unwrap_or_else(|e| e.into_inner());
            now(Standing::Ready {
                version: version.clone(),
                terms: note.terms,
                ends: note.ends,
                new,
            });
            if let Some(old) = before {
                let _ = renew::clear(&folder().join(old));
            }
            // The end of the program waits for this lock, and must not wait for the engine's as well.
            drop(works);
            // One that is installed without the user is no news. This one waits for them.
            if note.terms {
                tell(d, &note.version, "newer.ready", "newer.terms");
            }
        }
        Err(Why::NotOurs(why)) => {
            next(EVERY);
            return refused(why);
        }
        Err(e @ (Why::Later(_) | Why::Stuck(_))) => {
            eprintln!("SealedOff: the update has to wait: {e:?}");
            if matches!(e, Why::Stuck(_)) {
                next(EVERY);
            }
            if before.is_none() {
                now(Standing::Waiting(version));
            }
        }
    }
    changed();
}

/// Tells the user in a notification, once for each version.
fn tell(d: &Desktop, version: &str, title: &str, body: &str) {
    if !d.engine.lock().unwrap().tell_once(version) {
        return;
    }
    let t = Strings::load();
    crate::notify::show(
        "sealedoff.newer",
        &t.t(title, &[("version", version)]),
        &t.t(body, &[]),
        // It only tells: SealedOff opens no website by itself.
        "",
    );
}

/// Looks for a newer SealedOff now (*Check for Updates…*, *Check now*), also while updates are off or
/// paused, because the user asked for it. It starts no update of a Space and waits for none. Returns
/// at once; the page is told how it goes. Returns false if nothing may be fetched until the user has
/// answered what they want of updates.
#[command]
pub(crate) async fn newer_check(app: Shared<'_>) -> crate::engine::Res<bool> {
    use sealedoff_engine::updates::Standing as Chosen;
    let may = crate::engine::engine(app, |m| Ok(m.updates_standing() != Chosen::Untrusted)).await?;
    if may {
        crate::updates::look_for_newer(&app.handle, true);
    }
    Ok(may)
}

/// Returns what the Updates page shows of SealedOff's own version. `seen` is when the newest release
/// note was signed, or 0 if none was ever read, and when it was last known whether there is a newer
/// version. `paused` is whether a Space is paused.
pub(crate) fn view(seen: (u64, u64), paused: bool) -> serde_json::Value {
    let standing = standing();
    let arrived = match standing {
        Standing::Fetching(_) => renew::arrived(),
        _ => None,
    };
    let (is, version) = match standing {
        Standing::Quiet => ("quiet", None),
        Standing::Fetching(v) => ("fetching", Some(v)),
        Standing::Ready {
            version,
            terms: true,
            ..
        } => ("terms", Some(version)),
        Standing::Ready { version, .. } => ("ready", Some(version)),
        Standing::Yours(v) => ("yours", Some(v)),
        Standing::Waiting(v) => ("waiting", Some(v)),
        Standing::NeedsMac(v) => ("needsMac", Some(v)),
        Standing::Refused => ("refused", None),
    };
    serde_json::json!({
        "is": is,
        "version": version,
        "look": *LOOK.lock().unwrap_or_else(|e| e.into_inner()),
        "arrived": arrived,
        "checked": seen.1,
        "known": seen.0 > 0,
        "paused": paused,
        "asking": asking(),
    })
}

/// Returns the line for the menu bar panel, if there is a newer version to tell of.
pub(crate) fn told(t: &Strings) -> Option<String> {
    match standing() {
        Standing::Ready { version, .. } => Some(t.t("newer.ready", &[("version", &version)])),
        Standing::Yours(version) | Standing::Waiting(version) | Standing::NeedsMac(version) => {
            Some(t.t("newer.title", &[("version", &version)]))
        }
        _ => None,
    }
}

/// Set while the question of *Restart to update* waits for its answer.
static ASKING: AtomicBool = AtomicBool::new(false);

/// Returns whether the question of *Restart to update* waits for its answer.
pub(crate) fn asking() -> bool {
    ASKING.load(Ordering::SeqCst)
}

/// The question while it waits. The page is told when it comes and when it goes, however it goes.
struct Asking(Handle);

impl Asking {
    /// Begins it. Returns `None` if one waits already.
    fn begin(host: Handle) -> Option<Asking> {
        if ASKING.swap(true, Ordering::SeqCst) {
            return None;
        }
        host.emit("updates-changed", ());
        Some(Asking(host))
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        ASKING.store(false, Ordering::SeqCst);
        self.0.emit("updates-changed", ());
    }
}

/// What became of a press on *Restart to update*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Pressed {
    /// SealedOff ends now, and starts again as the newer version.
    Restarts,
    /// The user decided against it, or the Mac locked before they answered.
    NotNow,
    /// The question was up already, and was brought to the front.
    Waits,
    /// No version is ready any more.
    Nothing,
}

/// Ends SealedOff, puts the newer version in its place and starts it (*Restart to update*).
///
/// The Mac asks first if a Space runs or something is being done to one, because that ends, and if a
/// Space is paused, because it may have to start fresh. Builds and updates of templates are no reason
/// to ask: they start again with the newer version. It also asks if the version has new terms,
/// or if updates are off or paused: the page could press its own button, and none of this is its to
/// decide. A second press while it asks shows the question again.
#[command]
pub(crate) async fn newer_restart(app: Shared<'_>) -> crate::engine::Res<Pressed> {
    let terms = match standing() {
        Standing::Ready { terms, ends, .. } if unix_now() < ends => terms,
        _ => return Ok(Pressed::Nothing),
    };
    let d = app.desktop.clone();
    let host = app.handle;
    // The list of apps is fetched again by itself.
    let works =
        (app.busy.lock().unwrap_or_else(|e| e.into_inner()).keys()).any(|id| id != "catalog");
    let pressed = crate::shell::spawn_blocking(move || {
        let (names, paused) = {
            let m = d.engine.lock().unwrap();
            let named = |ids: Vec<String>| -> Vec<String> {
                ids.iter()
                    .filter_map(|id| m.space(id).map(|r| r.name.clone()))
                    .collect()
            };
            // One that is being paused or resumed is stopped as SealedOff ends.
            let mut close = m.running_ids();
            close.extend(m.turning_ids());
            close.sort();
            close.dedup();
            (named(close), named(m.paused_ids()))
        };
        let own_will = terms || !crate::updates::by_itself(&d);
        let t = Strings::load();
        let Some(body) = why_ask(&t, &names, &paused, works, terms, own_will) else {
            return Pressed::Restarts;
        };
        let Some(_asking) = Asking::begin(host) else {
            sealedoff_platform_macos::apps::show_question();
            return Pressed::Waits;
        };
        // Three times *Not now* must not make the button dead: the user saves their work and presses
        // it again.
        match crate::updates::asked_each_time(
            &t.t("newer.ask", &[]),
            &body,
            &t.t("newer.ask.yes", &[]),
            &t.t("updates.sheet.notNow", &[]),
        ) {
            true => Pressed::Restarts,
            false => Pressed::NotNow,
        }
    })
    .await
    .map_err(crate::engine::Refused::other)?;
    if pressed == Pressed::Restarts {
        RESTART.store(true, Ordering::SeqCst);
        crate::alwayson::quit(&app.handle);
    }
    Ok(pressed)
}

/// Returns what the question of *Restart to update* says, or `None` if nothing has to be asked.
/// `names` are the Spaces that close, `paused` those that are paused, and `works` is whether something
/// is being done to a Space. `own_will` is whether only the user may decide this, whatever is open.
fn why_ask(
    t: &Strings,
    names: &[String],
    paused: &[String],
    works: bool,
    terms: bool,
    own_will: bool,
) -> Option<String> {
    if names.is_empty() && paused.is_empty() && !works && !own_will {
        return None;
    }
    let list = |names: &[String]| t.list(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut body = Vec::new();
    if terms {
        body.push(t.t("newer.ask.terms", &[]));
    }
    if !names.is_empty() {
        body.push(t.t("newer.ask.body", &[("names", &list(names))]));
    }
    if !paused.is_empty() {
        body.push(t.t("newer.ask.paused", &[("names", &list(paused))]));
    }
    if works {
        body.push(t.t("newer.ask.work", &[]));
    }
    Some(body.join("\n\n"))
}

/// Makes the page believe that `version` is ready, or that nothing is. With `how` it is being fetched
/// instead, or a look for one is under way, found nothing newer or failed. Nothing of it exists, so it
/// can't be put in place.
#[cfg(feature = "ui-test")]
pub(crate) fn pretend(host: &Handle, version: Option<String>, how: Option<&str>) {
    looked(match how {
        Some("checking") => Look::Checking,
        Some("newest") => Look::Newest,
        Some("failed") => Look::Failed,
        _ => Look::None,
    });
    now(match version {
        Some(version) if how == Some("fetching") => Standing::Fetching(version),
        Some(version) => Standing::Ready {
            version,
            terms: false,
            ends: unix_now() + 3600,
            new: renew::nothing(),
        },
        None => Standing::Quiet,
    });
    host.emit("updates-changed", ());
}

/// Returns whether SealedOff starts again after it has ended.
pub(crate) fn restarting() -> bool {
    RESTART.load(Ordering::SeqCst)
}

/// Returns whether a version that is ready may take this one's place now. `pressed` is whether the
/// user asked for it, `by_itself` whether updates are switched on and not paused, and `paused`
/// whether a Space is paused.
fn may_install(pressed: bool, terms: bool, by_itself: bool, paused: bool) -> bool {
    pressed || (by_itself && !terms && !paused)
}

/// Puts the newer version in this one's place, if one is ready. Called as the program ends, when
/// every Space is closed.
pub(crate) fn install(host: &Handle) {
    renew::stop();
    let _works = WORKS.lock().unwrap_or_else(|e| e.into_inner());
    let Standing::Ready {
        version,
        terms,
        ends,
        new,
    } = standing()
    else {
        return;
    };
    if unix_now() >= ends {
        return;
    }
    let Some(app) = host.try_state() else {
        return;
    };
    // The end must not wait for the engine. If it is busy, the update waits for the next time.
    let (by_itself, paused) = match app.desktop.engine.try_lock() {
        Ok(m) => (m.updates_standing().by_itself(), !m.paused_ids().is_empty()),
        Err(_) => (false, true),
    };
    if !may_install(restarting(), terms, by_itself, paused) {
        return;
    }
    let Some(place) = renew::place(&crate::engine::state_dir()) else {
        return;
    };
    match renew::put(&new, &place) {
        // It is done once, whoever else ends the program.
        Ok(()) => drop(now(Standing::Quiet)),
        Err(e) => {
            eprintln!("SealedOff: the update was not put in place: {e:?}");
            // Only if macOS did not allow it. Anything else may work the next time.
            if let (Why::Stuck(_), Ok(m)) = (e, app.desktop.engine.try_lock()) {
                m.set_newer_failed(&version);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_version_has_the_form_of_one() {
        assert!(release::version(crate::shell::VERSION).is_some());
    }

    /// The keys are in every release, and are neither the image's nor each other.
    #[test]
    fn the_release_has_its_two_keys() {
        let keys = sealedoff_image::parse_public_keys(KEYS).unwrap();
        let image = include_str!("../../../release/image.pub");
        let image = sealedoff_image::parse_public_key(image).unwrap();
        assert_eq!(keys.len(), 2);
        assert!(keys[0] != keys[1] && !keys.contains(&image));
    }

    /// Builds and updates of templates start again by themselves, so they are never in the question.
    #[test]
    fn restart_to_update_asks_only_about_what_would_be_lost() {
        let t = Strings::of("en", None);
        let some = |n: &str| vec![n.to_string()];
        let ask = |names: &[String], paused: &[String], works, terms, own_will| {
            why_ask(&t, names, paused, works, terms, own_will)
        };
        assert_eq!(ask(&[], &[], false, false, false), None);
        let open = ask(&some("Work"), &[], false, false, false).unwrap();
        assert!(open.contains("Work") && !open.contains("\n"));
        assert!(ask(&[], &some("Money"), false, false, false)
            .unwrap()
            .contains("Money"));
        assert!(ask(&[], &[], true, false, false).is_some());
        assert!(ask(&[], &[], false, true, true).is_some(), "new terms");
        assert!(ask(&[], &[], false, false, true).is_some(), "off or paused");
    }

    /// By itself only while updates are on, never past new terms, and never under a paused Space.
    #[test]
    fn what_changes_the_terms_waits_for_a_press() {
        assert!(may_install(false, false, true, false));
        assert!(!may_install(false, false, false, false), "off or paused");
        assert!(!may_install(false, true, true, false), "new terms");
        assert!(!may_install(false, false, true, true), "a paused Space");
        assert!(may_install(true, true, false, true), "the user pressed");
    }
}
