// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Asks for every password and key in a window of the engine's own, and shows a recovery key there.
//!
//! The app is another program, whose source is not public. So it never gets a secret, and has no way to send one: it can
//! only have one of these windows opened, and learns whether the user went through with it.
//!
//! How it works:
//! 1. Each command here opens the one window (`crates/platform-macos/src/secret.rs`) and stays with it to the end.
//! 2. A loop shows what stands in the window, waits for what the user does, and acts on it.
//! 3. A wrong password is said in the window, which stays open.
//! 4. The window goes away when the command ends. When the Mac locks, that counts as Cancel.
//!
//! Where it fits:
//! - The page calls the commands. What they do with a secret is in `waysin.rs`, `engine/opening.rs`,
//!   `engine/lifecycle.rs`, `engine/network.rs`, `ready.rs` and `spacefile.rs`.

use crate::engine::{engine, keyed, Refused, Res};
use crate::shell::{block_on, Handle};
use crate::util::{blocking, on_main};
use crate::waysin;
use sealedoff_command::command;
use sealedoff_desktop_macos::Strings;
use sealedoff_engine::opening::Period;
use sealedoff_platform_macos::files;
use sealedoff_platform_macos::secret::{self, Did, Fields, Looks, Row, Window};
use sealedoff_policy::Unlock as Opens;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

/// The window with the words for it.
struct Talk {
    host: Handle,
    w: Window,
    t: Strings,
}

/// Opens the window and runs `f` with it, on a thread that may wait. Refused while another one is open.
async fn talk<T: Send + 'static>(
    host: Handle,
    f: impl FnOnce(&Talk) -> Res<T> + Send + 'static,
) -> Res<T> {
    blocking(move || {
        let w = secret::open().ok_or(Refused::Busy)?;
        let t = Strings::load();
        f(&Talk { host, w, t })
    })
    .await
}

impl Talk {
    fn t(&self, key: &str) -> String {
        self.t.t(key, &[])
    }

    /// Shows `rows` with the main button `ok`, which can be pressed if `ok_on`.
    fn show(&self, rows: Vec<Row>, ok: String, ok_on: bool, busy: bool) {
        self.w.show(&Looks {
            rows,
            ok,
            ok_on,
            cancel: self.t("cancel"),
            busy,
        });
    }

    fn title(&self, text: String) -> Row {
        Row::Title { id: "title", text }
    }

    fn lead(&self, text: String) -> Row {
        Row::Text { id: "lead", text }
    }

    /// Returns a field for a secret.
    fn field(&self, id: &'static str, label: String, shown: bool) -> Row {
        Row::Field {
            id,
            label,
            secret: true,
            shown,
            mono: false,
            value: None,
        }
    }

    /// Returns the link that shows or hides what is typed.
    fn eye(&self, shown: bool) -> Row {
        let text = self.t(if shown { "pass.hide" } else { "pass.show" });
        Row::Link { id: "eye", text }
    }

    /// Returns the line for what went wrong; `None` takes no room.
    fn wrong(&self, e: &Option<String>) -> Row {
        Row::Error {
            id: "error",
            text: e.clone().unwrap_or_default(),
        }
    }

    /// Asks for one secret until `f` takes it. Returns `None` if the user cancels.
    fn ask<T>(
        &self,
        title: &str,
        lead: &str,
        label: &str,
        ok: &str,
        mut f: impl FnMut(Zeroizing<String>) -> Res<T>,
    ) -> Res<Option<T>> {
        let (mut shown, mut any, mut error) = (false, false, None);
        loop {
            let rows = |shown| {
                vec![
                    self.title(title.into()),
                    self.lead(lead.into()),
                    self.field("secret", label.into(), shown),
                    self.eye(shown),
                ]
            };
            let all = |shown, error: &Option<String>| {
                let mut r = rows(shown);
                r.push(self.wrong(error));
                r
            };
            self.show(all(shown, &error), ok.into(), any, false);
            let (did, fields) = self.w.next();
            any = !fields.get("secret").is_empty();
            match did {
                Did::Cancel => return Ok(None),
                Did::Link(_) => shown = !shown,
                Did::Ok if any => {
                    self.show(all(shown, &None), ok.into(), false, true);
                    match f(fields.get("secret")) {
                        Ok(v) => return Ok(Some(v)),
                        Err(e) => error = Some(self.said(&e)),
                    }
                }
                _ => error = None,
            }
        }
    }

    /// Returns a refusal as the sentence for the window.
    fn said(&self, e: &Refused) -> String {
        e.said(&self.t)
    }
}

// ---- A new password ------------------------------------------------------------------------------------------------

/// How good a new master password is, in words, and whether it may be set.
fn meter(t: &Strings, pw: &str) -> (String, bool) {
    let len = sealedoff_keyring::length(pw);
    let least = sealedoff_keyring::MIN_PASSPHRASE;
    let kinds = [
        pw.chars().any(|c| c.is_ascii_lowercase()),
        pw.chars().any(|c| c.is_ascii_uppercase()),
        pw.chars().any(|c| c.is_ascii_digit()),
        pw.chars().any(|c| !c.is_ascii_alphanumeric()),
    ]
    .into_iter()
    .filter(|k| *k)
    .count();
    let say = |k: &str| t.t(k, &[]);
    match len {
        0 => (say("pass.meter.empty"), false),
        n if n < least => (t.plural("pass.meter.short", (least - n) as u64, &[]), false),
        _ if sealedoff_engine::easy::weak(pw) => (say("pass.meter.weak"), false),
        n if n >= 22 || (n >= 16 && kinds >= 2) => (say("pass.meter.veryStrong"), true),
        n if n >= 16 || kinds >= 3 => (say("pass.meter.strong"), true),
        _ => (say("pass.meter.ok"), true),
    }
}

/// Returns whether another keyboard may lack a character of `pw`. Full-width letters and spaces count
/// as plain ones, as they do when the password is used.
fn other_keyboard(pw: &str) -> bool {
    sealedoff_keyring::spelled(pw)
        .chars()
        .any(|c| !matches!(c, ' '..='~'))
}

/// What is known of the two fields for a new master password.
#[derive(Default)]
struct New {
    shown: bool,
    /// The password that SealedOff suggested, while it is still the one in the field.
    suggested: Option<Zeroizing<String>>,
    copied: bool,
    /// Set for one drawing: the suggestion goes into both fields.
    put: bool,
}

impl New {
    /// Returns the rows for the two fields, and whether what is in them may be set.
    fn rows(&mut self, k: &Talk, label: String, f: &Fields) -> (Vec<Row>, bool) {
        let (mut pw, mut again) = (f.get("new"), f.get("again"));
        if self.put {
            let s = self.suggested.clone().unwrap_or_default();
            (pw, again) = (s.clone(), s);
        } else if self.suggested.as_ref().is_some_and(|s| *s != pw) {
            // It was changed, so it is the user's own now.
            (self.suggested, self.copied) = (None, false);
        }
        let (word, good) = meter(&k.t, &pw);
        let same = *again == *pw;
        let compared = match (good && !again.is_empty(), same) {
            (true, true) => k.t("pass.same"),
            (true, false) if !pw.starts_with(again.as_str()) => k.t("pass.differ"),
            _ => String::new(),
        };
        let value = |text: &str| self.put.then(|| text.to_string());
        let (v1, v2) = (value(&pw), value(&again));
        self.put = false;
        let field = |id, label, value| Row::Field {
            id,
            label,
            secret: true,
            shown: self.shown,
            mono: false,
            value,
        };
        let when = |on: bool, key: &str| if on { k.t(key) } else { String::new() };
        let has = self.suggested.is_some();
        let rows = vec![
            field("new", label, v1),
            Row::Note {
                id: "meter",
                text: word,
            },
            Row::Note {
                id: "keyboard",
                text: when(other_keyboard(&pw), "pass.otherKeyboard"),
            },
            Row::Link {
                id: "suggest",
                text: k.t("pass.suggest"),
            },
            field("again", k.t("pass.again"), v2),
            k.eye(self.shown),
            Row::Note {
                id: "match",
                text: compared,
            },
            Row::Note {
                id: "keep",
                text: when(
                    has,
                    if self.copied {
                        "pass.copied"
                    } else {
                        "pass.keepIt"
                    },
                ),
            },
            Row::Link {
                id: "copy",
                text: when(has, "pass.copy"),
            },
        ];
        (rows, good && same)
    }

    /// Does what one of the links says. Returns whether it was one of these.
    fn link(&mut self, id: &str) -> Res<bool> {
        match id {
            "eye" => self.shown = !self.shown,
            "suggest" => {
                let s = Zeroizing::new(waysin::suggest_passphrase()?);
                *self = New {
                    shown: true,
                    suggested: Some(s),
                    copied: false,
                    put: true,
                };
            }
            "copy" => {
                if let Some(s) = &self.suggested {
                    waysin::copy_secret(s)?;
                    self.copied = true;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// Asks for a new master password until `f` takes it. With `now`, the present one is asked for too, under that label.
fn new_password<T>(
    k: &Talk,
    title: &str,
    lead: &str,
    now: Option<&str>,
    ok: &str,
    mut f: impl FnMut(Zeroizing<String>, Zeroizing<String>) -> Res<T>,
) -> Res<Option<T>> {
    let label = if now.is_some() {
        "pass.newLabel"
    } else {
        "pass.label"
    };
    let (mut new, mut fields, mut error) = (New::default(), Fields::default(), None::<String>);
    loop {
        let draw = |new: &mut New, error: &Option<String>, busy: bool| {
            let mut rows = vec![k.title(k.t(title)), k.lead(k.t(lead))];
            if let Some(now) = now {
                rows.push(k.field("now", k.t(now), new.shown));
            }
            let (more, good) = new.rows(k, k.t(label), &fields);
            rows.extend(more);
            rows.push(k.wrong(error));
            let can = good && (now.is_none() || !fields.get("now").is_empty());
            k.show(rows, k.t(ok), can, busy);
            can
        };
        let can = draw(&mut new, &error, false);
        let (did, got) = k.w.next();
        match did {
            Did::Cancel => return Ok(None),
            Did::Link(id) => {
                fields = got;
                error = new.link(&id).err().map(|e| k.said(&e));
            }
            Did::Ok if can => {
                fields = got;
                let again = |new: &mut New| {
                    let mut rows = vec![k.title(k.t(title)), k.lead(k.t(lead))];
                    if let Some(now) = now {
                        rows.push(k.field("now", k.t(now), new.shown));
                    }
                    rows.extend(new.rows(k, k.t(label), &fields).0);
                    rows.push(k.wrong(&None));
                    k.show(rows, k.t(ok), false, true);
                };
                again(&mut new);
                match f(fields.get("now"), fields.get("new")) {
                    Ok(v) => return Ok(Some(v)),
                    Err(e) => error = Some(k.said(&e)),
                }
            }
            _ => {
                fields = got;
                error = None;
            }
        }
    }
}

// ---- The recovery key ----------------------------------------------------------------------------------------------

/// How the user keeps the key.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    Copy,
    Paper,
    File,
}

/// Shows a new recovery key until the user has kept it, or closes the window. Returns whether it is kept.
fn show_key(k: &Talk, key: Zeroizing<String>) -> Res<bool> {
    let app = k.host.state();
    let made = sealedoff_platform_macos::language::long_date(crate::util::unix_now());
    let (mut way, mut seen, mut wrote, mut printed) = (None::<Way>, false, false, false);
    let (mut saved, mut check, mut said, mut error) = (None, false, String::new(), None::<String>);
    loop {
        let hidden = || key.split('-').map(|_| "••••").collect::<Vec<_>>().join("-");
        let some = printed || wrote;
        let mut rows = vec![
            k.title(k.t(match way {
                None => "key.ask.title",
                Some(Way::Paper) => "key.paper.title",
                _ => "key.keep.title",
            })),
            k.lead(k.t("key.lead")),
            Row::Key {
                id: "key",
                text: if seen { key.to_string() } else { hidden() },
            },
            Row::Link {
                id: "see",
                text: k.t(if seen { "key.hide" } else { "key.show" }),
            },
            Row::Note {
                id: "never",
                text: k.t("key.never"),
            },
        ];
        let link = |id, key: &str| Row::Link { id, text: k.t(key) };
        let note = |id, text| Row::Text { id, text };
        // A short line, and the one under it.
        let both = |key: &str| {
            let (a, b) = (k.t(key), k.t(&format!("{key}.body")));
            k.t.t("list.titled", &[("a", &a), ("b", &b)])
        };
        match way {
            None => rows.extend([
                link("w-copy", "key.way.copy"),
                link("w-paper", "key.way.paper"),
                link("w-file", "key.way.file"),
            ]),
            Some(Way::Copy) => rows.extend([
                note("copied", both("key.copied")),
                link("w-copy", "key.copy.again"),
            ]),
            Some(Way::Paper) => {
                rows.push(note("paper", k.t("key.paper.lead")));
                if printed {
                    rows.push(note("printed", both("key.printed")));
                } else if wrote {
                    rows.push(note("writing", k.t("key.paper.writing")));
                }
                rows.push(link(
                    "print",
                    if printed {
                        "key.print.again"
                    } else {
                        "key.print"
                    },
                ));
                if !some {
                    rows.push(link("write", "key.paper.write"));
                } else if check {
                    rows.push(Row::Field {
                        id: "typed",
                        label: k.t("key.check.field"),
                        secret: false,
                        shown: true,
                        mono: true,
                        value: None,
                    });
                    rows.push(link("check-go", "key.check.go"));
                    rows.push(note("said", said.clone()));
                } else {
                    rows.push(link("check", "key.check"));
                }
            }
            Some(Way::File) => {
                let (place, name): &(String, String) = saved.as_ref().expect("a file was saved");
                let head = k.t.t(&format!("key.saved.{place}"), &[("name", name)]);
                rows.push(note("saved", head));
                rows.push(note("where", k.t(&format!("key.saved.{place}.body"))));
                if place != "stick" {
                    rows.push(link("w-file", "key.save.stick"));
                }
            }
        }
        if way.is_some() {
            rows.push(link("other", "key.other"));
        }
        rows.push(k.wrong(&error));
        let (ok, can) = match way {
            None => ("", false),
            Some(Way::Copy) => ("key.copy.kept", true),
            Some(Way::Paper) => (if some { "key.paper.kept" } else { "" }, some),
            Some(Way::File) => ("ways.continue", true),
        };
        let ok = if ok.is_empty() {
            String::new()
        } else {
            k.t(ok)
        };
        k.show(rows, ok, can, false);
        let (did, fields) = k.w.next();
        let id = match did {
            Did::Cancel => return Ok(false),
            Did::Ok if can => {
                match block_on(engine(app, |m| m.keep_recovery_key())) {
                    Ok(()) => return Ok(true),
                    Err(e) => error = Some(k.said(&e)),
                }
                continue;
            }
            Did::Link(id) => id,
            _ => continue,
        };
        let done = match id.as_str() {
            "see" => {
                seen = !seen;
                wrote |= way == Some(Way::Paper) && seen;
                Ok(())
            }
            "w-copy" => waysin::copy_secret(&key).map(|()| way = Some(Way::Copy)),
            "w-paper" => {
                (way, seen, wrote, printed, check) = (Some(Way::Paper), false, false, false, false);
                Ok(())
            }
            "w-file" => block_on(waysin::save_key(app, &key, &made)).map(|at| {
                if let Some(at) = at {
                    (saved, way) = (Some(at.said()), Some(Way::File));
                }
            }),
            "write" => {
                (wrote, seen) = (true, true);
                Ok(())
            }
            "print" => match block_on(waysin::print_key(app, &key, &made)) {
                Ok(true) => {
                    printed = true;
                    Ok(())
                }
                Ok(false) => Err(keyed("key.notPrinted", "", "")),
                Err(e) => Err(e),
            },
            "check" => {
                (check, seen, said) = (true, false, String::new());
                Ok(())
            }
            "check-go" => {
                said = k.t(match waysin::check_copy(&key, &fields.get("typed")) {
                    Ok(true) => "key.check.right",
                    Ok(false) => "key.check.wrong",
                    Err(_) => "error.recoveryTypo",
                });
                Ok(())
            }
            _ => {
                (way, seen, check) = (None, false, false);
                Ok(())
            }
        };
        error = done.err().map(|e| k.said(&e));
    }
}

// ---- The master password's windows ---------------------------------------------------------------------------------

/// What the window for the master password is opened for.
#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Master {
    /// There is none yet.
    SetUp,
    Change,
    /// It is forgotten, and Touch ID proves who asks.
    Forgot,
    /// The recovery key was put off, and is made and kept now.
    Save,
    /// A new recovery key takes the place of the old one.
    New,
}

/// How a window ended.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Ended {
    Done,
    /// The password is set, but the recovery key is not kept yet.
    KeyLater,
    Cancelled,
}

/// Opens the window for the master password and the recovery key.
#[command]
pub(crate) async fn master_window(host: Handle, kind: Master) -> Res<Ended> {
    talk(host, move |k| {
        let app = k.host.state();
        let go = "ways.continue";
        let key = match kind {
            Master::Change => {
                let done = new_password(
                    k,
                    "ways.change.title",
                    "ways.change.lead",
                    Some("ways.change.now"),
                    "ways.save",
                    |now, new| block_on(waysin::change_master_password(app, now, new)),
                )?;
                return Ok(if done.is_some() {
                    Ended::Done
                } else {
                    Ended::Cancelled
                });
            }
            Master::SetUp => new_password(
                k,
                "ways.setUp.title",
                "ways.setUp.lead",
                None,
                go,
                |_, new| block_on(waysin::set_up_recovery(app, new)),
            )?,
            Master::Forgot => new_password(
                k,
                "ways.forgot.title",
                "ways.forgot.lead",
                None,
                go,
                |_, new| block_on(waysin::forgot_master_password(app, new)),
            )?,
            Master::Save | Master::New => {
                let of = if kind == Master::Save {
                    "ways.ask.save"
                } else {
                    "ways.ask.new"
                };
                let (title, lead) = (k.t(of), k.t(&format!("{of}Body")));
                k.ask(&title, &lead, &k.t("pass.label"), &k.t(go), |s| {
                    block_on(waysin::new_recovery_key(app, s))
                })?
            }
        };
        let Some(key) = key else {
            return Ok(Ended::Cancelled);
        };
        if show_key(k, key)? {
            return Ok(Ended::Done);
        }
        // Nobody kept this key, so it opens nothing, and the one before goes on working.
        block_on(engine(app, |m| m.drop_new_recovery_key()))?;
        Ok(if kind == Master::New {
            Ended::Cancelled
        } else {
            Ended::KeyLater
        })
    })
    .await
}

/// Asks for the master password in the first run, and then has the recovery key kept.
#[command]
pub(crate) async fn first_password_window(host: Handle) -> Res<Ended> {
    talk(host, |k| {
        let app = k.host.state();
        let key = new_password(
            k,
            "ways.setUp.title",
            "ways.setUp.lead",
            None,
            "ways.continue",
            |_, new| block_on(waysin::first_password(app, new)),
        )?;
        Ok(match key {
            None => Ended::Cancelled,
            Some(key) => match show_key(k, key)? {
                true => Ended::Done,
                false => Ended::KeyLater,
            },
        })
    })
    .await
}

/// Opens the Spaces `ids` with the master password or the recovery key, for when Touch ID can't. Returns whether they
/// are open.
#[command]
pub(crate) async fn unlock_window(host: Handle, ids: Vec<String>) -> Res<bool> {
    talk(host, move |k| {
        let app = k.host.state();
        let done = either(
            k,
            "pass.open.title",
            ["pass.open.lead"; 2],
            ["pass.open.useRecovery", "pass.open.useMaster"],
            false,
            "pass.open.unlock",
            |s, by_key| {
                for id in &ids {
                    block_on(crate::engine::unlock_with(
                        app,
                        id.clone(),
                        s.clone(),
                        by_key,
                    ))?;
                }
                Ok(())
            },
        )?;
        Ok(done.is_some())
    })
    .await
}

/// Makes a folder from another Mac this Mac's own, or checks who is there after the records changed (`held`). Returns
/// whether that was done.
#[command]
pub(crate) async fn back_window(host: Handle, held: bool, by_key: bool) -> Res<bool> {
    talk(host, move |k| {
        let app = k.host.state();
        let lead = if held { "back.held" } else { "back.away" };
        let swap = ["back.useKey", "back.usePass"];
        let done = either(
            k,
            "back.pw.title",
            [lead, "back.key.lead"],
            swap,
            by_key,
            "back.open",
            |s, by_key| {
                block_on(waysin::get_back_in(app, s.clone(), by_key)).map(|used_key| (s, used_key))
            },
        )?;
        let Some((secret, used_key)) = done else {
            return Ok(false);
        };
        if used_key {
            // The Spaces are open now. A new password is offered, and the old one stays without it.
            new_password(
                k,
                "back.newpw.title",
                "back.newpw.lead",
                None,
                "back.newpw.go",
                |_, new| block_on(waysin::change_master_password(app, secret.clone(), new)),
            )?;
        }
        Ok(true)
    })
    .await
}

/// Asks for the master password or the recovery key, whichever the user has, until `f` takes it. `leads` and `swap` are
/// for the password first, and for the key second.
fn either<T>(
    k: &Talk,
    title: &str,
    leads: [&str; 2],
    swap: [&str; 2],
    mut by_key: bool,
    ok: &str,
    mut f: impl FnMut(Zeroizing<String>, bool) -> Res<T>,
) -> Res<Option<T>> {
    let (mut shown, mut any, mut error, mut put) =
        (false, false, None::<String>, None::<Zeroizing<String>>);
    loop {
        let mut draw = |busy: bool, any: bool, error: &Option<String>| {
            let at = usize::from(by_key);
            let mut rows = vec![
                k.title(k.t(if by_key { "back.key.title" } else { title })),
                k.lead(k.t(leads[at])),
                Row::Field {
                    id: if by_key { "key" } else { "secret" },
                    label: k.t(["pass.open.field", "back.key.field"][at]),
                    secret: true,
                    // A recovery key is read off paper, so it is shown as it is typed.
                    shown: shown || by_key,
                    mono: by_key,
                    value: put.take().map(|s| s.to_string()),
                },
            ];
            if by_key {
                rows.push(Row::Note {
                    id: "note",
                    text: k.t("back.key.note"),
                });
                rows.push(Row::Link {
                    id: "file",
                    text: k.t("back.key.file"),
                });
            } else {
                rows.push(k.eye(shown));
            }
            rows.push(Row::Link {
                id: "swap",
                text: k.t(swap[at]),
            });
            rows.push(k.wrong(error));
            k.show(rows, k.t(ok), any && !busy, busy);
        };
        draw(false, any, &error);
        let (did, fields) = k.w.next();
        let typed = fields.get(if by_key { "key" } else { "secret" });
        any = !typed.is_empty();
        match did {
            Did::Cancel => return Ok(None),
            Did::Link(id) if id == "eye" => shown = !shown,
            Did::Link(id) if id == "swap" => (by_key, any, error) = (!by_key, false, None),
            Did::Link(_) => match block_on(waysin::read_key(k.host.state())) {
                Ok(Some(key)) => (put, any, error) = (Some(key), true, None),
                Ok(None) => {}
                Err(e) => error = Some(k.said(&e)),
            },
            Did::Ok if any => {
                draw(true, any, &None);
                match f(typed, by_key) {
                    Ok(v) => return Ok(Some(v)),
                    Err(e) => error = Some(k.said(&e)),
                }
            }
            _ => error = None,
        }
    }
}

// ---- A Space's own password ----------------------------------------------------------------------------------------

/// What the window for a Space's own password is opened for.
#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Own {
    Set,
    Change,
    Open,
    Check,
    /// The password is taken off, and the Space then opens in this way.
    Remove,
}

/// How the window for a Space's own password ended.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum OwnEnded {
    Done,
    Cancelled,
    /// The user forgot the password. The page says what is left to do.
    Forgot,
}

/// Opens the window for the own password of Space `id`. `how` is how the Space opens once its password is off.
#[command]
pub(crate) async fn own_window(
    host: Handle,
    id: String,
    mode: Own,
    how: Option<Opens>,
) -> Res<OwnEnded> {
    let name = {
        let id = id.clone();
        engine(host.state(), move |m| {
            Ok(m.space(&id).map(|r| r.name.clone()))
        })
        .await?
    };
    let name = name.ok_or("no such Space")?;
    talk(host, move |k| match mode {
        Own::Set | Own::Change => own_new(k, &id, &name, mode == Own::Change),
        Own::Open => own_open(k, &id, &name),
        Own::Check | Own::Remove => {
            own_once(k, &id, &name, if mode == Own::Check { None } else { how })
        }
    })
    .await
}

/// Reads how Space `id` opens, as the page gets it.
fn opening(k: &Talk, id: &str) -> Res<serde_json::Value> {
    let o = block_on(crate::engine::how_it_opens(k.host.state(), id.into()))?;
    serde_json::to_value(o).map_err(Refused::other)
}

/// The periods that Touch ID may open a Space for, as the user is offered them.
const PERIODS: [&str; 4] = ["day", "week", "twoWeeks", "always"];

/// Asks for a new password of a Space's own, twice, with a hint and the time that Touch ID opens it for.
fn own_new(k: &Talk, id: &str, name: &str, change: bool) -> Res<OwnEnded> {
    let app = k.host.state();
    let o = opening(k, id)?;
    let touch = o["touchId"] == true;
    let n = |key: &str| k.t.t(key, &[("name", name)]);
    let mut period = o["period"].as_str().unwrap_or("twoWeeks").to_string();
    let (mut shown, mut put, mut suggested) = (false, None::<Zeroizing<String>>, false);
    let (mut fields, mut error, mut busy) = (Fields::default(), None::<String>, false);
    loop {
        let pw = put.clone().unwrap_or_else(|| fields.get("password"));
        let again = if put.is_some() {
            Zeroizing::default()
        } else {
            fields.get("again")
        };
        let easy = !pw.is_empty() && sealedoff_engine::opening::guessable(&pw, name);
        let differ = !again.is_empty() && *again != *pw;
        let when = |on: bool, key: &str| if on { k.t(key) } else { String::new() };
        let empty = put.is_some().then(String::new);
        let mut rows = vec![
            k.title(n(if change {
                "own.changeTitle"
            } else {
                "own.setTitle"
            })),
            k.lead(n("own.lead")),
        ];
        if change {
            rows.push(k.field("current", k.t("own.current"), shown));
        }
        rows.extend([
            Row::Field {
                id: "password",
                label: k.t("own.password"),
                secret: true,
                shown,
                mono: false,
                value: put.take().map(|s| s.to_string()),
            },
            Row::Link {
                id: "suggest",
                text: k.t("own.suggest"),
            },
            Row::Note {
                id: "suggested",
                text: when(suggested, "own.suggestNote"),
            },
            Row::Note {
                id: "keyboard",
                text: when(other_keyboard(&pw), "pass.otherKeyboard"),
            },
            Row::Error {
                id: "easy",
                text: when(easy, "own.guessable"),
            },
            Row::Field {
                id: "again",
                label: k.t("own.again"),
                secret: true,
                shown,
                mono: false,
                value: empty,
            },
            Row::Link {
                id: "eye",
                text: k.t(if shown { "own.hide" } else { "own.show" }),
            },
            Row::Error {
                id: "differ",
                text: when(differ, "own.mismatch"),
            },
            Row::Field {
                id: "hint",
                label: k.t("own.hint"),
                secret: false,
                shown: true,
                mono: false,
                value: None,
            },
            Row::Note {
                id: "hint-note",
                text: k.t("own.hintNote"),
            },
        ]);
        if touch {
            let of = PERIODS.map(|p| (p.to_string(), k.t(&format!("opens.period.{p}"))));
            rows.push(Row::Choice {
                id: "period",
                label: n("own.periodLabel"),
                of: of.into(),
                on: period.clone(),
            });
        } else {
            rows.push(Row::Note {
                id: "no-touch",
                text: n("own.noTouch"),
            });
        }
        rows.push(Row::Text {
            id: "gone",
            text: n("opens.gone"),
        });
        rows.push(k.wrong(&error));
        let can = !pw.is_empty()
            && *again == *pw
            && !easy
            && (!change || !fields.get("current").is_empty());
        k.show(rows, k.t("own.set"), can, busy);
        if busy {
            let hint = Some(fields.get("hint").to_string()).filter(|h| !h.is_empty());
            let p: Period =
                serde_json::from_value(period.clone().into()).map_err(Refused::other)?;
            let id = id.to_string();
            let done = if change {
                let now = fields.get("current");
                block_on(crate::engine::change_own_password(
                    app, id, now, pw, hint, p,
                ))
            } else {
                block_on(crate::engine::set_own_password(app, id, pw, hint, p))
            };
            match done {
                Ok(()) => return Ok(OwnEnded::Done),
                Err(e) => (error, busy) = (Some(own_wrong(k, name, &e)), false),
            }
            continue;
        }
        let (did, got) = k.w.next();
        fields = got;
        error = None;
        match did {
            Did::Cancel => return Ok(OwnEnded::Cancelled),
            Did::Choice(_, v) => period = v,
            Did::Link(id) if id == "suggest" => {
                let words = Zeroizing::new(waysin::suggest_passphrase()?.replace('-', " "));
                (put, suggested, shown) = (Some(words), true, true);
            }
            Did::Link(_) => shown = !shown,
            Did::Ok => busy = can,
            Did::Typed => {}
        }
    }
}

/// Returns the sentence for a refusal about a Space's own password.
fn own_wrong(k: &Talk, name: &str, e: &Refused) -> String {
    match e.key() {
        "own.wrong" => k.t.t("own.wrong", &[("name", name)]),
        "own.wait" => wait_line(k, e.field("wait").and_then(|w| w.as_u64()).unwrap_or(0)),
        _ => k.said(e),
    }
}

/// Returns the sentence that says how long to wait before the next try, or nothing.
fn wait_line(k: &Talk, secs: u64) -> String {
    let wait = match secs {
        0 => return String::new(),
        s if s >= 60 => k.t.plural("own.mins", s.div_ceil(60), &[]),
        s => k.t.plural("own.secs", s, &[]),
    };
    k.t.t("own.waitLine", &[("wait", &wait)])
}

/// Asks for a Space's own password to open it.
fn own_open(k: &Talk, id: &str, name: &str) -> Res<OwnEnded> {
    let app = k.host.state();
    let n = |key: &str| k.t.t(key, &[("name", name)]);
    let (mut shown, mut any, mut error, mut hint) = (false, false, String::new(), None::<String>);
    let mut o = opening(k, id)?;
    loop {
        let secs = match o["period"].as_str() {
            Some("day") => 86_400,
            Some("week") => 604_800,
            Some("twoWeeks") => 1_209_600,
            _ => 0,
        };
        let why = o["why"].as_str().map(|w| n(&format!("own.why.{w}")));
        let has_hint = o["hasHint"] == true;
        let tried = o["tries"].as_u64().unwrap_or(0);
        let after = if o["touchId"] == true && secs > 0 {
            let date =
                sealedoff_platform_macos::language::day_month(crate::util::unix_now() + secs);
            k.t.t("own.after", &[("date", &date)])
        } else {
            String::new()
        };
        let when = |on: bool, s: String| if on { s } else { String::new() };
        let rows = vec![
            k.title(n("own.openTitle")),
            k.lead(why.unwrap_or_default()),
            Row::Note {
                id: "nudge",
                text: when(o["nudge"] == true, n("own.nudge")),
            },
            k.field("secret", n("own.field"), shown),
            k.eye(shown),
            Row::Error {
                id: "error",
                text: error.clone(),
            },
            Row::Note {
                id: "wait",
                text: wait_line(k, o["wait"].as_u64().unwrap_or(0)),
            },
            Row::Note {
                id: "point",
                text: when(
                    has_hint && tried >= 10 && hint.is_none(),
                    k.t("own.hintPoint"),
                ),
            },
            Row::Link {
                id: "hint",
                text: when(has_hint && hint.is_none(), k.t("own.showHint")),
            },
            Row::Note {
                id: "hint-is",
                text: hint
                    .as_ref()
                    .map_or(String::new(), |h| k.t.t("own.hintIs", &[("hint", h)])),
            },
            Row::Note {
                id: "after",
                text: after,
            },
            Row::Link {
                id: "forgot",
                text: k.t("own.forgot"),
            },
        ];
        k.show(rows, k.t("own.open"), any, false);
        let (did, fields) = k.w.next();
        any = !fields.get("secret").is_empty();
        match did {
            Did::Cancel => return Ok(OwnEnded::Cancelled),
            Did::Link(l) if l == "eye" => shown = !shown,
            Did::Link(l) if l == "forgot" => return Ok(OwnEnded::Forgot),
            Did::Link(_) => {
                hint = block_on(crate::engine::own_hint(app, id.into())).unwrap_or(None)
            }
            Did::Ok if any => {
                match block_on(crate::engine::unlock_own(
                    app,
                    id.into(),
                    fields.get("secret"),
                )) {
                    Ok(()) => return Ok(OwnEnded::Done),
                    Err(e) if e.key() == "own.wait" => error = String::new(),
                    Err(e) => error = own_wrong(k, name, &e),
                }
                o = opening(k, id)?;
            }
            _ => error = String::new(),
        }
    }
}

/// Asks for a Space's own password once more: to take it off (`how` it opens then), or only to see that it is known.
fn own_once(k: &Talk, id: &str, name: &str, how: Option<Opens>) -> Res<OwnEnded> {
    let app = k.host.state();
    let n = |key: &str| k.t.t(key, &[("name", name)]);
    let (title, lead, ok) = match how {
        None => ("own.checkTitle", k.t("own.checkLine"), "own.checkButton"),
        Some(how) => {
            let how = serde_json::to_value(how).map_err(Refused::other)?;
            let how = k.t(&format!("opens.how.{}", how.as_str().unwrap_or_default()));
            let lead = k.t.t("own.removeLine", &[("name", name), ("how", &how)]);
            ("own.removeTitle", lead, "own.removeButton")
        }
    };
    let done = k.ask(&n(title), &lead, &n("own.field"), &k.t(ok), |s| {
        let wrong = |e: Refused| Refused::Said(own_wrong(k, name, &e));
        match how {
            Some(how) => {
                block_on(crate::engine::remove_own_password(app, id.into(), s, how)).map_err(wrong)
            }
            None => match block_on(crate::engine::check_own_password(app, id.into(), s)) {
                Ok(true) => Ok(()),
                Ok(false) => Err(Refused::Said(n("own.wrong"))),
                Err(e) => Err(wrong(e)),
            },
        }
    })?;
    Ok(if done.is_some() {
        OwnEnded::Done
    } else {
        OwnEnded::Cancelled
    })
}

// ---- A VPN's file and login ----------------------------------------------------------------------------------------

/// The VPN file that the user chose, until a Space takes it. It holds a private key.
static VPN: Mutex<Option<sealedoff_protocol::VpnSetup>> = Mutex::new(None);

/// Returns the servers in the chosen VPN file, or none if no file is chosen.
pub(crate) fn vpn_servers() -> Vec<String> {
    let chosen = VPN.lock().unwrap_or_else(|e| e.into_inner());
    chosen
        .as_ref()
        .and_then(|s| vpn_info(&s.config))
        .map(|(_, servers, _)| servers)
        .unwrap_or_default()
}

/// The most that is read of a VPN's file.
const MOST_VPN: u64 = 1 << 20;

/// What the page is told of the VPN's file.
#[derive(Serialize)]
pub struct VpnFile {
    kind: &'static str,
    file: String,
    servers: Vec<String>,
}

/// What stands in a VPN's file: its kind, its servers, and whether it asks for a login. `None` if it is no VPN's file.
fn vpn_info(text: &str) -> Option<(sealedoff_protocol::VpnKind, Vec<String>, bool)> {
    use sealedoff_protocol::VpnKind;
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let has = |s: &str| lines.iter().any(|l| l.eq_ignore_ascii_case(s));
    let words = |l: &str| l.split_whitespace().map(String::from).collect::<Vec<_>>();
    if has("[Interface]") && has("[Peer]") {
        let ends = lines.iter().filter_map(|l| l.split_once('='));
        let ends = ends.filter(|(k, _)| k.trim().eq_ignore_ascii_case("endpoint"));
        return Some((
            VpnKind::WireGuard,
            ends.map(|(_, v)| v.trim().into()).collect(),
            false,
        ));
    }
    let remotes: Vec<String> = lines
        .iter()
        .map(|l| words(l))
        .filter(|w| w.len() > 1 && w[0].eq_ignore_ascii_case("remote"))
        .map(|w| w[1..w.len().min(3)].join(":"))
        .collect();
    (!remotes.is_empty()).then(|| (VpnKind::OpenVpn, remotes, has("auth-user-pass")))
}

/// Has the user choose a VPN's file, and asks for its login if it needs one. Both stay here until [`vpn_use`]. Returns
/// `None` if the user cancels.
#[command]
pub(crate) async fn vpn_choose(host: Handle) -> Res<Option<VpnFile>> {
    let path = match crate::journeys::pretend_vpn_file() {
        Some(path) => path,
        None => {
            let message = Strings::load().t("net.vpnFileHint", &[]);
            on_main(host.state(), move || files::ask_for_file(&message)).await?
        }
    };
    let Some(path) = path else {
        return Ok(None);
    };
    let not = || keyed("net.vpnNotAFile", "", "");
    let config = {
        use std::io::Read;
        let mut text = Zeroizing::new(String::new());
        let f = std::fs::File::open(&path).map_err(Refused::other)?;
        f.take(MOST_VPN)
            .read_to_string(&mut text)
            .map_err(|_| not())?;
        text
    };
    let (kind, servers, login) = vpn_info(&config).ok_or_else(not)?;
    let mut setup = sealedoff_protocol::VpnSetup {
        kind,
        config: config.to_string(),
        username: String::new(),
        password: String::new(),
    };
    if login {
        let asked = talk(host, |k| {
            let mut can = false;
            loop {
                let user = Row::Field {
                    id: "user",
                    label: k.t("net.vpnUser"),
                    secret: false,
                    shown: true,
                    mono: false,
                    value: None,
                };
                let rows = vec![
                    k.title(k.t("net.vpnLogin")),
                    user,
                    k.field("pass", k.t("net.vpnPass"), false),
                ];
                k.show(rows, k.t("ways.continue"), can, false);
                let (did, f) = k.w.next();
                can = !f.get("user").is_empty() && !f.get("pass").is_empty();
                match did {
                    Did::Cancel => return Ok(None),
                    Did::Ok if can => return Ok(Some((f.get("user"), f.get("pass")))),
                    _ => {}
                }
            }
        })
        .await?;
        let Some((user, pass)) = asked else {
            return Ok(None);
        };
        (setup.username, setup.password) = (user.to_string(), pass.to_string());
    }
    *VPN.lock().unwrap() = Some(setup);
    Ok(Some(VpnFile {
        kind: match kind {
            sealedoff_protocol::VpnKind::WireGuard => "wireguard",
            sealedoff_protocol::VpnKind::OpenVpn => "openvpn",
        },
        file: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        servers,
    }))
}

/// Gives the chosen VPN file to Space `id`. Returns the VPN's servers.
#[command]
pub(crate) async fn vpn_use(host: Handle, id: String) -> Res<Vec<String>> {
    let setup = VPN.lock().unwrap().take().ok_or("no VPN file was chosen")?;
    crate::engine::set_vpn(host.state(), id, setup).await
}

/// Forgets the chosen VPN file, because its sheet was closed.
#[command]
pub(crate) fn vpn_forget() {
    *VPN.lock().unwrap() = None;
}

// ---- A Space file's password, and a secret for a copy --------------------------------------------------------------

/// Asks for the password of the locked Space file that has the Add sheet. Returns what the sheet shows, or `None` if the
/// user cancels.
#[command]
pub(crate) async fn space_file_unlock(host: Handle) -> Res<Option<crate::spacefile::Sheet>> {
    talk(host, |k| {
        let t = |key: &str| k.t(key);
        k.ask(
            &t("file.locked.title"),
            "",
            &t("file.locked.password"),
            &t("file.locked.open"),
            |s| block_on(crate::spacefile::plan(k.host.state(), Some(s))),
        )
    })
    .await
}

/// Asks twice for the password that a new Space file is locked with. Returns `None` if the user cancels.
pub(crate) async fn file_password(host: Handle) -> Res<Option<Zeroizing<String>>> {
    talk(host, |k| {
        let (mut shown, mut f) = (false, Fields::default());
        loop {
            let (one, two) = (f.get("one"), f.get("two"));
            let differ = !two.is_empty() && *one != *two;
            let rows = vec![
                k.title(k.t("file.save.password")),
                k.lead(k.t("file.save.passwordLine")),
                k.field("one", k.t("file.save.first"), shown),
                k.field("two", k.t("file.save.again"), shown),
                k.eye(shown),
                k.wrong(&differ.then(|| k.t("file.save.mismatch"))),
            ];
            let can = !one.is_empty() && *one == *two;
            k.show(rows, k.t("ways.continue"), can, false);
            let (did, got) = k.w.next();
            f = got;
            match did {
                Did::Cancel => return Ok(None),
                Did::Link(_) => shown = !shown,
                Did::Ok if can => return Ok(Some(one)),
                _ => {}
            }
        }
    })
    .await
}

/// Asks for the master password, or for the recovery key, for a Space that is made from a template without Touch ID.
pub(crate) async fn one_secret(host: Handle, by_key: bool) -> Res<Option<Zeroizing<String>>> {
    let label = if by_key {
        "ready.secret.recovery"
    } else {
        "ready.secret.pass"
    };
    talk(host, move |k| {
        k.ask(&k.t(label), "", &k.t(label), &k.t("ways.continue"), Ok)
    })
    .await
}

/// Closes the window and forgets the VPN file, because the Mac locks.
pub(crate) fn lock() {
    secret::take_down();
    if let Some(mut v) = VPN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        v.config.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_password_is_judged_as_it_is_typed() {
        let t = Strings::of("en-GB", None);
        for (pw, word, good) in [
            ("", "At least 12 characters", false),
            ("short one", "3 more characters", false),
            ("eleven char", "1 more character", false),
            ("twelve chars", "OK. Longer is stronger", true),
            ("passwordpassword", "Too easy to guess", false),
            ("Twelve-Chars", "Strong", true),
            ("maple-orbit-velvet-harbor-tiger", "Very strong", true),
            // An emoji made of several parts is one character.
            ("👨‍👩‍👧‍👦👍🏽🇯🇵", "9 more characters", false),
        ] {
            assert_eq!(meter(&t, pw), (word.to_string(), good), "{pw}");
        }
        assert!(meter(&t, "わたしのねこはしろいです").1);
    }

    #[test]
    fn a_character_that_another_keyboard_may_lack_is_said() {
        for pw in [
            "café am Fluss",
            "わたし",
            "пароль",
            "👍",
            "naïve€",
            "Straße",
        ] {
            assert!(other_keyboard(pw), "{pw}");
        }
        for pw in ["", "maple-orbit ~!", "ｍａｐｌｅ　１"] {
            assert!(!other_keyboard(pw), "{pw}");
        }
    }

    #[test]
    fn a_vpns_file_is_known_by_what_is_in_it() {
        use sealedoff_protocol::VpnKind;
        let wg = "[Interface]\nPrivateKey = x\n[Peer]\nEndpoint = vpn.example:51820\n";
        assert_eq!(
            vpn_info(wg),
            Some((VpnKind::WireGuard, vec!["vpn.example:51820".into()], false))
        );
        let ov = "client\nremote vpn.example 1194 udp\nauth-user-pass\n";
        assert_eq!(
            vpn_info(ov),
            Some((VpnKind::OpenVpn, vec!["vpn.example:1194".into()], true))
        );
        assert_eq!(vpn_info("a letter to a friend"), None);
    }
}
