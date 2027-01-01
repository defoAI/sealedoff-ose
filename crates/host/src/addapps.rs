// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Restarts a running Space so that an app the user just added to it can appear.
//!
//! A running Space has only the apps it started with, so a new one needs the Space to start again.
//! When nothing in the Space can be seen, heard or lost, that happens without a question. Otherwise
//! the Mac draws a sheet that names what closes, and the Space restarts only after a yes.
//!
//! How it works:
//! 1. The engine says which apps a restart would bring, and what is going on in the Space
//!    (`Facts`). The rules about what may be lost are in the engine, not here.
//! 2. The user is asked if the facts call for it.
//! 3. The Space restarts. The apps that were open in it are opened again, if the Space keeps its
//!    files.
//!
//! Where it fits:
//! - Called when an app was added: by `engine/apps.rs`, `engine/templates.rs` and `jobs.rs`; and by
//!   the page, for *Restart…* and *Undo*.
//! - An app that an assistant adds never comes here: the user then said yes to the app, not to a
//!   restart.
//! - `updates.rs` asks and restarts in the same way after an update, and has the sheet that is used
//!   here.

use crate::engine::{busy, engine, open_staged, restart_now, Refused, Res};
use crate::shell::{Handle, Shared};
use crate::updates::{asked, busy_line, live};
use sealedoff_command::command;
use sealedoff_desktop_macos::{Desktop, Strings};
use sealedoff_engine::updates::{After, Facts};

/// How long [`added`] waits for a Space that is busy, for example while an app opens in it, in
/// seconds.
const BUSY_WAIT_SECS: u32 = 60;

/// Returns the apps that running Space `id` would gain by starting again, and what is going on in
/// it now.
///
/// If the Space's windows can't be looked at, it counts as having open windows and a running send,
/// so that nothing is lost by mistake.
fn standing(d: &Desktop, id: &str) -> (Vec<String>, Facts) {
    let (windows, sending) = live(d).get(id).copied().unwrap_or((true, true));
    let m = d.engine.lock().unwrap();
    (
        m.at_next_start(id).0,
        m.update_facts(id, windows, sending, true),
    )
}

/// Returns the apps with a window open in Space `id`. They are read from memory and are never
/// written down (UP-14).
pub(crate) fn open_in(d: &Desktop, id: &str) -> Vec<String> {
    d.space(id)
        .map(|v| v.app_windows())
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, windows)| *windows > 0)
        .map(|(app, _)| app)
        .collect()
}

/// Returns whether Space `id` would start again for its new apps without a question. The screen
/// shows this.
pub(crate) fn by_itself(d: &Desktop, id: &str) -> bool {
    standing(d, id).1.by_itself()
}

/// Restarts Space `id` for an app it was just given, if nothing is going on in it. Called after
/// every way of adding an app.
///
/// The Space is looked at again when its turn comes, so a window that was opened meanwhile keeps
/// the Space as it is. A busy Space is tried again every second, for up to [`BUSY_WAIT_SECS`].
pub(crate) fn added(handle: &Handle, id: String) {
    let handle = *handle;
    crate::shell::spawn(async move {
        let app = handle.state();
        for _ in 0..BUSY_WAIT_SECS {
            let (d, i) = (app.desktop.clone(), id.clone());
            let look = crate::shell::spawn_blocking(move || standing(&d, &i)).await;
            let Ok((apps, facts)) = look else { return };
            if apps.is_empty() || !facts.by_itself() {
                break;
            }
            let i = id.clone();
            let did = busy(app, &id, "busy.restarting", None, move |d| {
                let (apps, facts) = standing(&d, &i);
                if apps.is_empty() || !facts.by_itself() {
                    return Ok(());
                }
                restart_now(&d, &i)
            })
            .await;
            match did {
                Err(Refused::Busy) => crate::engine::tokio_sleep(1).await,
                Err(e) => {
                    eprintln!(
                        "SealedOff: a Space did not start again for its new app: {}",
                        e.for_log()
                    );
                    break;
                }
                Ok(()) => break,
            }
        }
        handle.emit("spaces-changed", ());
    });
}

/// Returns what an app is called: one of SealedOff's own by its translated name, any other as the
/// Space's template names it.
fn app_name(d: &Desktop, t: &Strings, space: &str, app: &str) -> String {
    let key = format!("app.{app}");
    if t.has(&key) {
        return t.t(&key, &[]);
    }
    let m = d.engine.lock().unwrap();
    m.space(space)
        .and_then(|r| r.template.as_deref())
        .and_then(|x| m.template_apps(x).into_iter().find(|a| a.id == app))
        .map_or_else(|| t.t("card.window", &[]), |a| a.name)
}

/// Returns the question's title, its body and the label of the yes button.
///
/// `new` are the apps that wait, `open` the apps with a window open, and `f` what is going on in
/// the Space.
fn words(
    t: &Strings,
    name: &str,
    new: &[String],
    open: &[String],
    f: &Facts,
) -> (String, String, String) {
    let list = |v: &[String]| t.list(&v.iter().map(String::as_str).collect::<Vec<_>>());
    let vars = [("name", name), ("app", &list(new))];
    let after = f.after();
    let mut body = if after == After::Erased {
        t.t("updates.sheet.erased", &[("name", name)])
    } else if open.is_empty() {
        t.t("addApps.restart.plain", &[("name", name)])
    } else {
        let key = match after {
            After::StaysClosed => "addApps.restart.closes",
            _ => "addApps.restart.reopens",
        };
        t.plural(
            key,
            open.len() as u64,
            &[("name", name), ("apps", &list(open))],
        )
    };
    for b in &f.busy {
        body = t.t("list.sentences", &[("a", &body), ("b", &busy_line(t, b))]);
    }
    (
        t.t("addApps.restart.title", &vars),
        body,
        t.t("addApps.restart.yes", &vars),
    )
}

/// Restarts Space `id` for its new apps, after asking if something in the Space could be lost. This
/// is the page's *Restart…*.
///
/// `app_id` is the app the user pressed, if it was one of them: it is opened at the end. The apps
/// that were open are opened again too, but not in a Space that forgets, goes through Tor or a VPN,
/// or has no internet. Returns false if the user said not now.
#[command]
pub(crate) async fn restart_for_apps(
    app: Shared<'_>,
    id: String,
    app_id: Option<String>,
) -> Res<bool> {
    // The user is asked in a sheet the Mac draws, unless nothing in the Space could be lost.
    let (d, i, a) = (app.desktop.clone(), id.clone(), app_id.clone());
    let yes = crate::shell::spawn_blocking(move || {
        let (apps, facts) = standing(&d, &i);
        if apps.is_empty() || facts.by_itself() {
            return Ok(true);
        }
        let t = Strings::load();
        let named =
            |v: Vec<String>| -> Vec<String> { v.iter().map(|x| app_name(&d, &t, &i, x)).collect() };
        let mut open = named(open_in(&d, &i));
        if open.is_empty() && facts.windows {
            open.push(t.t("card.window", &[]));
        }
        let new = named(a.map_or(apps, |a| vec![a]));
        let name = d.engine.lock().unwrap().space(&i).map(|r| r.name.clone());
        let (title, body, yes) = words(&t, &name.unwrap_or_default(), &new, &open, &facts);
        asked(&title, &body, &yes, &t.t("updates.sheet.notNow", &[]))
    })
    .await
    .map_err(Refused::other)??;
    if !yes {
        return Ok(false);
    }
    let i = id.clone();
    let waits = engine(app, move |m| Ok(!m.at_next_start(&i).0.is_empty())).await?;
    let mut again = Vec::new();
    // The Space may have started again while the question was on the screen.
    if waits {
        let i = id.clone();
        again = busy(app, &id, "busy.restarting", None, move |d| {
            let facts = standing(&d, &i).1;
            let open = open_in(&d, &i);
            restart_now(&d, &i)?;
            Ok(match facts.after() {
                After::Erased | After::StaysClosed => Vec::new(),
                _ => open,
            })
        })
        .await?;
        app.handle.emit("spaces-changed", ());
    }
    let last = app_id.clone();
    again.retain(|a| Some(a) != last.as_ref());
    for a in again {
        if let Err(e) = open_staged(app, id.clone(), a).await {
            eprintln!(
                "SealedOff: an app was not opened again after a restart: {}",
                e.for_log()
            );
        }
    }
    if let Some(a) = app_id {
        open_staged(app, id, a).await?;
    }
    Ok(true)
}

/// Puts an app that was taken out of a Space back in its place. This is the page's *Undo*.
#[command]
pub(crate) async fn put_app_back(app: Shared<'_>, id: String, app_id: String) -> Res<()> {
    let i = id.clone();
    engine(app, move |m| m.put_app_back(&i, &app_id)).await?;
    added(&app.handle, id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_engine::updates::Busy;

    /// Returns the words of the question for a Space called Work, in English.
    fn said(new: &[&str], open: &[&str], f: Facts) -> (String, String, String) {
        let own = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        words(
            &Strings::of("en-GB", None),
            "Work",
            &own(new),
            &own(open),
            &f,
        )
    }

    /// No window is ever closed without a question that names the app, the Space, what closes and
    /// what becomes of it.
    #[test]
    fn the_question_says_what_closes_and_what_comes_back() {
        let open = Facts {
            windows: true,
            opens_unasked: true,
            ..Default::default()
        };
        let (title, body, yes) = said(&["Chromium"], &["Firefox"], open.clone());
        assert_eq!(title, "Restart Work to open Chromium?");
        assert_eq!(
            body,
            "Firefox is open in Work. It closes and opens again, so anything not sent or saved there is lost. Finish it first."
        );
        assert_eq!(yes, "Restart and open Chromium");
        let (title, body, _) = said(&["Chromium", "GIMP"], &["Firefox", "Mail"], open.clone());
        assert_eq!(title, "Restart Work to open Chromium and GIMP?");
        assert!(body.starts_with("Firefox and Mail are open in Work. They close and open again"));
        let hidden = Facts {
            hidden: true,
            ..open.clone()
        };
        let body = said(&["Chromium"], &["Firefox"], hidden).1;
        assert!(body.contains("closes") && !body.contains("again"), "{body}");
        let forgets = Facts {
            forgets: true,
            ..open
        };
        assert!(said(&["Chromium"], &["Firefox"], forgets)
            .1
            .contains("erased"));
        let sound = Facts {
            busy: vec![Busy::Sound],
            opens_unasked: true,
            ..Default::default()
        };
        let body = said(&["Chromium"], &[], sound).1;
        assert!(body.contains("It is playing sound."), "{body}");
    }
}
