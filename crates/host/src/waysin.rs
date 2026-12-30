// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes and changes the master password and the recovery key, and uses them to get back in on
//! another Mac.
//!
//! The master password and the recovery key open the Spaces when Touch ID can't. The recovery key
//! is nine groups of four characters, which the user keeps on paper or as a PDF. SealedOff shows it
//! once and does not store it: this file writes it only into the PDF that the user asks for, and
//! never into the log.
//!
//! Both are typed and shown only in the engine's own windows (`secrets.rs`). No command here takes one
//! from the app or gives one to it. The copies that this file holds are wiped from memory when they
//! are no longer needed.
//!
//! How it works:
//! - *The master password*: suggested, checked for being too easy, set up, changed, or replaced
//!   when it is forgotten.
//! - *The recovery key*: a new one is made, and the old one works until the user says that the new
//!   one is kept.
//! - *The key's page*: a PDF that is saved or printed, and read again when the key is needed.
//! - *Getting back in*: a state folder from another Mac is opened with either secret, and its
//!   Spaces are checked one by one.
//!
//! Where it fits:
//! - The page (the Mac app and the first run) calls the commands. `engine/lock_guard.rs`
//!   and quitting call `clear_copy`.
//! - What the secrets open is in `crates/keyring`; the engine's `getback.rs` and `keyring.rs` keep
//!   the records. The Mac's panels are in `crates/platform-macos`.

use crate::engine::{engine, explain, keyed, App, Refused, Res};
use crate::shell::Shared;
use crate::util::{blocking, on_main};
use sealedoff_command::command;
use sealedoff_desktop_macos::Strings;
use sealedoff_engine::getback::{Claim, Standing};
use sealedoff_engine::EngineError;
use sealedoff_keyring::{Fallback, Keyring, KeyringError, RecoveryKey};
use sealedoff_platform_macos::{files, tomac};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use zeroize::Zeroizing;

/// Whether the master password and the recovery key are set up and kept, for Settings and for the
/// reminder.
#[derive(serde::Serialize)]
pub struct Recovery {
    /// What the engine knows of both.
    #[serde(flatten)]
    ways: sealedoff_engine::getback::Recovery,
    /// The names of the Spaces that neither of them opens yet, because those Spaces were made
    /// before and have not been opened since.
    waiting: Vec<String>,
    /// How many Spaces from another Mac have settings that the user still has to look at.
    to_check: usize,
}

/// Returns how the master password and the recovery key stand. It runs off the main thread, because
/// a Touch ID prompt can hold the engine's lock and the window must not wait for that.
#[command]
pub async fn recovery(app: Shared<'_>) -> Res<Recovery> {
    engine(app, |m| {
        use sealedoff_engine::getback::ClaimState;
        let ways = m.recovery();
        Ok(Recovery {
            waiting: m
                .without_fallback()
                .iter()
                .filter_map(|id| m.space(id).map(|r| r.name.clone()))
                .collect(),
            to_check: m
                .claims()
                .iter()
                .filter(|c| c.state == ClaimState::Check)
                .count(),
            ways,
        })
    })
    .await
}

/// Opens the keyring with what the user typed. Returns the proof that it is open, and whether it
/// was opened with the recovery key.
///
/// With `as_key` only the recovery key is accepted, and a typing mistake in it is told apart from a
/// wrong key. Otherwise either secret is. The slow part, which makes a password hard to guess, runs
/// without the engine's lock.
async fn open(app: &App, typed: Zeroizing<String>, as_key: bool) -> Res<(Fallback, bool)> {
    let ring: Keyring = engine(app, |m| m.keyring_to_open()).await?;
    blocking(move || {
        let out = if as_key {
            RecoveryKey::parse(&typed)
                .and_then(|k| ring.open_with_recovery(&k))
                .map(|f| (f, true))
        } else {
            ring.open_with_typed(&typed)
        };
        out.map_err(|e| match e {
            KeyringError::WrongSecret if as_key => keyed("error.wrongKey", "", ""),
            KeyringError::WrongSecret => keyed("error.wrongPassword", "", ""),
            e => explain(Box::new(EngineError::from(e))),
        })
    })
    .await
}

// ---- The master password -----------------------------------------------------------------------

/// Refuses a password that is long enough but too easy to guess. One that is too short is refused
/// by the keyring, with a message of its own.
fn good(password: &str) -> Res<()> {
    if sealedoff_keyring::length(password) >= sealedoff_keyring::MIN_PASSPHRASE
        && sealedoff_engine::easy::weak(password)
    {
        return Err(keyed("error.weakPassword", "", ""));
    }
    Ok(())
}

/// Familiar words to suggest a password from, so that it can be remembered (EFF's long list, CC BY
/// 4.0).
const WORDS: &str = include_str!("../words.txt");
/// How many words a suggested password has.
const SUGGESTED: usize = 5;

/// Suggests a master password: five familiar words, picked with the randomness of the operating
/// system.
pub(crate) fn suggest_passphrase() -> Res<String> {
    let words: Vec<&str> = WORDS.lines().collect();
    let mut out = Vec::new();
    while out.len() < SUGGESTED {
        let mut b = [0u8; 4];
        getrandom::fill(&mut b).map_err(Refused::other)?;
        out.push(words[u32::from_le_bytes(b) as usize % words.len()]);
    }
    Ok(out.join("-"))
}

/// Sets up the master password, and makes and returns the recovery key (SE-2, SE-5). Until the user
/// says that the key is kept, it counts as put off.
pub(crate) async fn set_up_recovery(
    app: Shared<'_>,
    password: Zeroizing<String>,
) -> Res<Zeroizing<String>> {
    good(&password)?;
    engine(app, move |m| m.set_up_keyring(&password).map(shown)).await
}

/// Sets the master password in the first run, and returns the recovery key that is made with it.
///
/// A keyring from a first run that was cut short is dropped: nothing depends on it yet.
pub(crate) async fn first_password(
    app: Shared<'_>,
    password: Zeroizing<String>,
) -> Res<Zeroizing<String>> {
    good(&password)?;
    engine(app, move |m| {
        m.drop_unused_keyring()?;
        m.set_up_keyring(&password).map(shown)
    })
    .await
}

/// Returns the recovery key as it is written.
fn shown(k: RecoveryKey) -> Zeroizing<String> {
    Zeroizing::new(k.display().to_string())
}

/// Changes the master password. `secret` is the old one or the recovery key, as proof. The recovery
/// key goes on working.
pub(crate) async fn change_master_password(
    app: Shared<'_>,
    secret: Zeroizing<String>,
    password: Zeroizing<String>,
) -> Res<()> {
    good(&password)?;
    let (proof, _) = open(app, secret, false).await?;
    engine(app, move |m| m.change_password(&proof, &password)).await
}

/// Replaces a forgotten master password on a Mac that still opens the Spaces (*Forgot it?*).
/// Returns a new recovery key.
///
/// Touch ID or the Mac's password proves who asks, and it is asked for even if it was given a
/// moment ago. The old recovery key stops working together with the old password.
pub(crate) async fn forgot_master_password(
    app: Shared<'_>,
    password: Zeroizing<String>,
) -> Res<Zeroizing<String>> {
    good(&password)?;
    let reason = Strings::load().t("ways.forgot.reason", &[]);
    engine(app, move |m| {
        m.replace_keyring(&password, &reason).map(shown)
    })
    .await
}

// ---- The recovery key --------------------------------------------------------------------------

/// Makes and returns a new recovery key. `secret` is the master password or the old key, as proof.
/// The old key works until the user says that the new one is kept ([`keep_recovery_key`]).
pub(crate) async fn new_recovery_key(
    app: Shared<'_>,
    secret: Zeroizing<String>,
) -> Res<Zeroizing<String>> {
    let (proof, _) = open(app, secret, false).await?;
    engine(app, move |m| m.new_recovery_key(&proof).map(shown)).await
}

/// Compares what the user typed from their paper with the key (*Check my copy*). Fails if what was
/// typed can't be a recovery key, because of a typing mistake.
pub(crate) fn check_copy(key: &str, typed: &str) -> Res<bool> {
    let typo = |e| explain(Box::new(EngineError::from(e)));
    let same = RecoveryKey::parse(typed).map_err(typo)?.display()
        == RecoveryKey::parse(key).map_err(typo)?.display();
    Ok(same)
}

/// The secret that SealedOff last put on the Mac's clipboard, so that it can be cleared again.
static COPIED: Mutex<Option<tomac::Written>> = Mutex::new(None);
/// How long a copied secret stays on the clipboard.
const COPY_LASTS: Duration = Duration::from_secs(60);

/// Copies the recovery key or a suggested password to the Mac's clipboard.
///
/// The copy is marked as a secret and stays on this Mac. It is cleared after a minute if it is
/// still there.
pub(crate) fn copy_secret(text: &str) -> Res<()> {
    // A random number tells this copy from every other.
    let mut mark = [0u8; 8];
    getrandom::fill(&mut mark).map_err(Refused::other)?;
    let put = tomac::put(text.as_bytes(), u64::from_le_bytes(mark))
        .ok_or_else(|| keyed("error.notCopied", "", ""))?;
    *COPIED.lock().unwrap() = Some(put);
    std::thread::spawn(move || {
        std::thread::sleep(COPY_LASTS);
        let mut copied = COPIED.lock().unwrap();
        // If something was copied again since, that copy has a minute of its own.
        if *copied == Some(put) {
            put.clear();
            *copied = None;
        }
    });
    Ok(())
}

/// Clears a copied secret from the clipboard at once, because the Mac locks or SealedOff quits.
pub fn clear_copy() {
    if let Some(w) = COPIED.lock().unwrap_or_else(|e| e.into_inner()).take() {
        w.clear();
    }
}

// ---- The key's page ----------------------------------------------------------------------------

/// Returns the name that the save panel suggests for the PDF.
fn file_name(words: &Strings) -> String {
    let name = words.t("key.file", &[]).replace(['/', ':'], "-");
    format!("{name}.pdf")
}

/// The most that is read of a file in which the user says the key is.
const MOST_BYTES: u64 = 8 * 1024 * 1024;

/// Returns the recovery key's page as a PDF. `made` is the date, as the page in the window writes
/// it. Fails if `key` is not a recovery key.
fn page(key: &str, made: &str) -> Res<Zeroizing<Vec<u8>>> {
    let key = RecoveryKey::parse(key).map_err(|_| keyed("error.recoveryTypo", "", ""))?;
    let made: String = made.chars().take(60).collect();
    page_in(&Strings::load(), &key.display(), &made)
}

/// Returns the page in the language of `words`.
///
/// It is written with the fonts that every PDF reader has, if they have all the letters. Otherwise
/// the Mac draws it with its own fonts, and the key must be readable in the result. If it is not,
/// the page is in English.
fn page_in(words: &Strings, key: &str, made: &str) -> Res<Zeroizing<Vec<u8>>> {
    let (title, made, notes) = said(words, made);
    if [&title, &made].into_iter().chain(&notes).all(|s| fits(s)) {
        return Ok(pdf(key, &title, &made, &notes));
    }
    // A page from which nobody can read the key is worse than one in English.
    let own = (words.tag(), words.rtl());
    let drawn = files::key_page(own, &title, &made, key, &notes.join("\n")).map(Zeroizing::new);
    let reads = |b: &[u8]| {
        let text = Zeroizing::new(files::pdf_text(b).unwrap_or_default());
        find_key(&text).is_some_and(|k| *k == key)
    };
    if let Some(page) = drawn.filter(|b| reads(b)) {
        return Ok(page);
    }
    eprintln!("SealedOff: the recovery key's page could not be drawn in this language");
    let (title, _, notes) = said(&Strings::of("en-GB", None), "");
    Ok(pdf(key, &title, "", &notes))
}

/// Returns the page's title, the line with its date, and the four notes about the key.
fn said(words: &Strings, made: &str) -> (String, String, [String; 4]) {
    let t = |k: &str| words.t(k, &[]);
    (
        t("key.title"),
        words.t("key.made", &[("date", made)]),
        [
            t("key.page.for"),
            t("key.page.use"),
            t("key.page.keep"),
            t("key.never"),
        ],
    )
}

/// Where the PDF was saved, for the sentence that the page shows.
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct Saved {
    place: files::Place,
    name: String,
}

impl Saved {
    /// Returns the kind of place, as the keys of the words name it, and the place's name.
    pub(crate) fn said(self) -> (String, String) {
        let place = serde_json::to_value(self.place).unwrap_or_default();
        (place.as_str().unwrap_or("mac").into(), self.name)
    }
}

/// Saves the recovery key as a PDF where the user chooses. Returns `None` if they cancel.
pub(crate) async fn save_key(app: Shared<'_>, key: &str, made: &str) -> Res<Option<Saved>> {
    let bytes = page(key, made)?;
    let chosen = match crate::journeys::pretend_file() {
        Some((path, place)) => path.map(|p| (p, Some(place))),
        None => {
            let words = Strings::load();
            let message = words.t("key.saveWhere", &[]);
            let name = file_name(&words);
            on_main(app, move || files::ask_where_to_save(&name, &message))
                .await?
                .map(|p| (p, None))
        }
    };
    let Some((path, pretend)) = chosen else {
        return Ok(None);
    };
    blocking(move || {
        write_page(&path, &bytes).map_err(|_| keyed("error.keyNotSaved", "", ""))?;
        let (place, name) = files::place(&path);
        Ok(Some(Saved {
            place: pretend.unwrap_or(place),
            name,
        }))
    })
    .await
}

/// Writes the PDF so that only this user can read it.
///
/// It is written whole under another name and then takes the place of a file that is there: the
/// save panel asked, but that file may be the only copy of a key. A link at `path` is replaced and
/// not followed. A file that could not be finished is removed.
fn write_page(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let new = crate::util::beside(path)?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    let out = f
        .write_all(bytes)
        .and_then(|()| f.sync_all())
        .and_then(|()| std::fs::rename(&new, path));
    if out.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    out
}

/// Prints the recovery key's page. Returns false if the user cancelled.
pub(crate) async fn print_key(app: Shared<'_>, key: &str, made: &str) -> Res<bool> {
    let bytes = page(key, made)?;
    if let Some(printed) = crate::journeys::pretend_print() {
        return Ok(printed);
    }
    let title = Strings::load().t("key.title", &[]);
    on_main(app, move || files::print_pdf(&bytes, &title)).await
}

/// Reads the recovery key from a file that the user picks (*Choose the PDF*). Returns `None` if
/// they cancel, and fails if no key is in the file.
pub(crate) async fn read_key(app: Shared<'_>) -> Res<Option<Zeroizing<String>>> {
    let path = match crate::journeys::pretend_file() {
        Some((path, _)) => path,
        None => {
            let message = Strings::load().t("key.openWhich", &[]);
            on_main(app, move || files::ask_for_file(&message)).await?
        }
    };
    let Some(path) = path else { return Ok(None) };
    blocking(move || {
        key_in(&path)
            .map(Some)
            .ok_or_else(|| keyed("error.noKeyInFile", "", ""))
    })
    .await
}

/// Finds the recovery key in a file. Returns `None` if there is none.
///
/// The file can be anything, so no more than [`MOST_BYTES`] are read, and only as text: first the
/// bytes themselves, then the text that the Mac finds in a PDF. The key's own checksum tells
/// whether something is a key.
fn key_in(path: &Path) -> Option<Zeroizing<String>> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Zeroizing::new(Vec::new());
    let file = std::fs::File::open(path).ok()?;
    file.take(MOST_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MOST_BYTES {
        return None;
    }
    find_key(&Zeroizing::new(
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
    .or_else(|| find_key(&Zeroizing::new(files::pdf_text(&bytes)?)))
}

/// Finds nine groups of four characters in a row that make a recovery key. Each may have its number
/// before it, as on the page.
fn find_key(text: &str) -> Option<Zeroizing<String>> {
    let groups: Vec<&str> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|g| !g.is_empty() && !(g.len() == 1 && g.as_bytes()[0].is_ascii_digit()))
        .collect();
    groups
        .windows(9)
        .filter(|w| w.iter().all(|g| g.len() == 4))
        .find_map(|w| RecoveryKey::parse(&Zeroizing::new(w.join("-"))).ok())
        .map(|k| k.display())
}

/// Room for the page's text, in bytes. A page has a few kilobytes in every language.
const PAGE_ROOM: usize = 16 << 10;

/// Writes the key's page as a PDF file: one page, Letter size.
///
/// It uses the fonts that every PDF reader has and is not compressed, so that the key can always be
/// read out of it. No name, no Mac and no Space is mentioned.
///
/// The nine groups stand in three rows of three, each with its number, and the whole key once more
/// on one line.
fn pdf(key: &str, title: &str, made: &str, notes: &[String]) -> Zeroizing<Vec<u8>> {
    // The buffer has more room than any page needs. The key is in it, and a string that has to grow
    // leaves copies behind in memory.
    let mut c = Zeroizing::new(String::with_capacity(PAGE_ROOM));
    // First what is drawn on the page, in a PDF's own commands.
    c.push_str("0.07 0.07 0.08 rg\n");
    let mut text = |font: &str, size: u32, x: u32, y: u32, s: &str| {
        c.push_str(&format!("BT /{font} {size} Tf {x} {y} Td ("));
        c.push_str(&Zeroizing::new(escaped(s)));
        c.push_str(") Tj ET\n");
    };
    text("B", 24, 72, 700, title);
    text("R", 11, 72, 678, made);
    for (i, g) in key.split('-').enumerate() {
        let (x, y) = (72 + 156 * (i as u32 % 3), 616 - 44 * (i as u32 / 3));
        text("R", 10, x, y, &(i + 1).to_string());
        text("M", 22, x + 18, y, g);
    }
    // The whole key on one line, to select and copy.
    text("M", 10, 72, 480, key);
    let mut y = 440;
    for n in notes {
        for line in wrapped(n, 84) {
            text("R", 11, 72, y, &line);
            y -= 16;
        }
        y -= 8;
    }
    // Then the file's eight objects: the catalogue, the pages, the page, its content, three fonts
    // and the title.
    let font = |f: &str| {
        format!("<< /Type /Font /Subtype /Type1 /BaseFont /{f} /Encoding /WinAnsiEncoding >>")
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /R 5 0 R /B 6 0 R /M 7 0 R >> >> >>".to_string(),
        // The page's content is put in here below.
        String::new(),
        font("Helvetica"),
        font("Helvetica-Bold"),
        font("Courier-Bold"),
        format!("<< /Title ({}) >>", escaped(title)),
    ];
    let mut out = Zeroizing::new(Vec::with_capacity(2 * PAGE_ROOM));
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut at = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        at.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}", i + 1).as_bytes());
        if o.is_empty() {
            out.extend_from_slice(format!("<< /Length {} >>\nstream\n", c.len()).as_bytes());
            out.extend_from_slice(c.as_bytes());
            out.extend_from_slice(b"endstream");
        }
        out.extend_from_slice(b"\nendobj\n");
    }
    // A PDF ends with a table of where each object begins.
    let table = out.len();
    let mut end = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for a in &at {
        end += &format!("{a:010} 00000 n \n");
    }
    end += &format!(
        "trailer\n<< /Size {} /Root 1 0 R /Info 8 0 R >>\nstartxref\n{table}\n%%EOF\n",
        objects.len() + 1
    );
    out.extend_from_slice(end.as_bytes());
    out
}

/// Returns whether the fonts that every PDF reader has can write all of `s`.
fn fits(s: &str) -> bool {
    s.chars()
        .all(|c| c == '?' || escaped(&c.to_string()) != "?")
}

/// Writes `s` as a PDF string in the encoding WinAnsi, using only ASCII. Other characters are
/// written by their code, and one that the encoding lacks becomes a question mark.
fn escaped(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '(' | ')' | '\\' => format!("\\{c}"),
            ' '..='~' => c.to_string(),
            '\u{2018}' => "\\221".into(),
            '\u{2019}' => "\\222".into(),
            '\u{201c}' => "\\223".into(),
            '\u{201d}' => "\\224".into(),
            '\u{2013}' => "\\226".into(),
            '\u{2014}' => "\\227".into(),
            '\u{20ac}' => "\\200".into(),
            '\u{201a}' => "\\202".into(),
            '\u{201e}' => "\\204".into(),
            '\u{2026}' => "\\205".into(),
            '\u{152}' => "\\214".into(),
            '\u{153}' => "\\234".into(),
            '\u{202f}' => "\\240".into(),
            '\u{a0}'..='\u{ff}' => format!("\\{:03o}", c as u32),
            _ => "?".into(),
        })
        .collect()
}

/// Breaks `s` into lines of at most `most` characters, between words.
fn wrapped(s: &str, most: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for w in s.split_whitespace() {
        let last = lines.last_mut().unwrap();
        if !last.is_empty() && last.chars().count() + 1 + w.chars().count() > most {
            lines.push(w.into());
        } else {
            if !last.is_empty() {
                last.push(' ');
            }
            last.push_str(w);
        }
    }
    lines
}

// ---- Getting back in ---------------------------------------------------------------------------

/// Makes a state folder from another Mac this Mac's own, with the master password or the recovery
/// key (`secret`; `key` says that it must be the key).
///
/// This Mac's Touch ID is asked for once. Returns whether the recovery key was used, because the
/// user then chooses a new master password.
pub(crate) async fn get_back_in(
    app: Shared<'_>,
    secret: Zeroizing<String>,
    key: bool,
) -> Res<bool> {
    let (proof, by_key) = open(app, secret, key).await?;
    engine(app, move |m| m.get_back_in(&proof)).await?;
    // The disk images were not checked while nothing in this folder was trusted.
    let desktop = app.desktop.clone();
    std::thread::spawn(move || desktop.check_images(None));
    Ok(by_key)
}

/// A Space on the page *Check your Spaces*, with its name and colour.
#[derive(serde::Serialize)]
pub struct ClaimRow {
    name: String,
    color: &'static str,
    #[serde(flatten)]
    claim: Claim,
}

/// Returns the Spaces that came from another Mac and what each was set to there.
#[command]
pub async fn claims(app: Shared<'_>) -> Res<Vec<ClaimRow>> {
    engine(app, |m| {
        let rows = m.claims().into_iter().filter_map(|claim| {
            let r = m.space(&claim.id)?;
            Some(ClaimRow {
                name: r.name.clone(),
                color: r.color.key(),
                claim,
            })
        });
        Ok(rows.collect())
    })
    .await
}

/// Gives Space `id` back the settings it had on the other Mac.
#[command]
pub async fn restore_claim(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| m.restore_claim(&id)).await
}

/// Ends the page *Check your Spaces*. The Spaces left on it stay as they are.
#[command]
pub async fn forget_claims(app: Shared<'_>) -> Res<()> {
    engine(app, |m| m.forget_claims()).await
}

/// Asks for Touch ID again after the user refused it when SealedOff opened.
///
/// The engine then reads everything as it would have at the start. If it finds records that it
/// can't trust or read, the command `startup_notes` tells the page about them.
#[command]
pub async fn ask_again(app: Shared<'_>) -> Res<()> {
    let found = engine(app, |m| {
        m.ask()?;
        let mut found = m.take_distrusted();
        found.extend(m.take_unreadable());
        Ok(found)
    })
    .await?;
    app.distrusted.lock().unwrap().extend(found);
    let desktop = app.desktop.clone();
    std::thread::spawn(move || desktop.check_images(None));
    Ok(())
}

/// Starts again with an empty state folder, for when nobody can open the one from another Mac.
///
/// The old folder is set aside whole under another name, nothing in it is deleted, and SealedOff
/// restarts. Refused unless the folder does come from another Mac.
#[command]
pub async fn start_fresh(app: Shared<'_>) -> Res<()> {
    let standing = engine(app, |m| Ok(m.recovery().standing)).await?;
    if !matches!(standing, Standing::Away | Standing::AwayNoKeyring) {
        return Err("only for a folder from another Mac".into());
    }
    set_aside(&crate::engine::state_dir()).map_err(Refused::other)?;
    app.handle.restart();
    Ok(())
}

/// Renames the folder `dir` to a name beside it that is free, such as "SealedOff (set aside 1)", in
/// the user's language. Returns the new path.
fn set_aside(dir: &Path) -> std::io::Result<PathBuf> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let to = (1..)
        .map(|n: u64| {
            let with = [("name", &*name), ("n", &n.to_string())];
            let aside = Strings::load().t("folder.setAside", &with);
            dir.with_file_name(sealedoff_words::plain(&aside).replace(['/', ':'], "-"))
        })
        .find(|p| !p.exists())
        .unwrap();
    std::fs::rename(dir, &to)?;
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a recovery key with the least work, so that the tests are fast.
    fn key() -> String {
        let (_, k) = Keyring::setup(
            "correct horse battery",
            sealedoff_keyring::KdfParams {
                memory_kib: 64,
                iterations: 1,
                parallelism: 1,
            },
        )
        .unwrap();
        k.display().to_string()
    }

    /// The key can be read out of the page, both from the file's bytes and by the Mac's PDF reader.
    #[test]
    fn the_page_is_a_pdf_the_mac_reads_and_the_key_comes_back_out_of_it() {
        let key = key();
        let bytes = page(&key, "25 December 2026").unwrap();
        // The second way matters because another app may have saved the PDF again, in its own form.
        assert_eq!(*find_key(&String::from_utf8_lossy(&bytes)).unwrap(), key);
        let text = files::pdf_text(&bytes).expect("a PDF the Mac opens");
        assert_eq!(*find_key(&text).unwrap(), key);
        assert!(text.contains("SealedOff recovery key") && text.contains("25 December 2026"));
        assert!(text.contains("We’ll never ask you for this key"), "{text}");
        if let Some(out) = std::env::var_os("SEALEDOFF_KEY_PAGE") {
            std::fs::write(out, &*bytes).unwrap();
        }
    }

    /// In each language that the app has, the key can be read out of the page and no letter is
    /// missing.
    #[test]
    fn the_page_is_readable_in_every_language() {
        let key = key();
        for l in sealedoff_words::LANGUAGES {
            let words = Strings::of(l.tag, None);
            let bytes = page_in(&words, &key, "2026-12-25").unwrap();
            let text = files::pdf_text(&bytes).expect("a PDF the Mac opens");
            assert_eq!(*find_key(&text).unwrap(), key, "{}", l.tag);
            assert!(!text.contains("????"), "{}: {text}", l.tag);
            assert!(file_name(&words).ends_with(".pdf"));
        }
        // Where Helvetica lacks the letters, the Mac's own fonts draw them, and the key can still
        // be read.
        for (own, title) in [
            (("ja", false), "リカバリーキー"),
            (("zh-Hans", false), "恢复密钥"),
            (("ko", false), "복구 키"),
            (("ar", true), "مفتاح الاسترداد"),
        ] {
            assert!(!fits(title));
            let page = files::key_page(own, title, "2026", &key, "a\nb").expect("a page");
            assert_eq!(*find_key(&files::pdf_text(&page).unwrap()).unwrap(), key);
        }
        assert!(fits("„Schlüssel“ … l’œuvre à 5 €?") && !fits("Ż"));
    }

    /// The PDF replaces a link instead of following it, only its user can read it, and a file is
    /// searched for a key with care.
    #[test]
    fn it_is_written_for_its_owner_alone_and_read_with_care() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (path, key) = (dir.path().join(file_name(&Strings::load())), key());
        let elsewhere = dir.path().join("other");
        std::fs::write(&elsewhere, "kept").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
        write_page(&path, &page(&key, "today").unwrap()).unwrap();
        assert_eq!(
            std::fs::read(&elsewhere).unwrap(),
            b"kept",
            "not through a link"
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            2,
            "no other copy"
        );
        assert_eq!(*key_in(&path).unwrap(), key);
        assert!(write_page(&dir.path().join("no/such"), b"x").is_err());
        // The key typed by hand into a text file, in small letters, after a word of four letters.
        std::fs::write(
            &path,
            format!("keep this:\n{}", key.to_lowercase().replace('-', " ")),
        )
        .unwrap();
        assert_eq!(*key_in(&path).unwrap(), key);
        // No key is found with one letter wrong, in a PDF without one, in a file that is too large,
        // or in a folder.
        let wrong = if key.starts_with('A') { "B" } else { "A" };
        std::fs::write(&path, format!("{wrong}{}", &key[1..])).unwrap();
        assert_eq!(key_in(&path), None);
        std::fs::write(&path, b"%PDF-1.4 nothing").unwrap();
        assert_eq!(key_in(&path), None);
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MOST_BYTES + 1)
            .unwrap();
        assert_eq!(key_in(&path), None);
        assert_eq!(key_in(dir.path()), None);
    }

    /// The list holds plain words, and a suggested password has five of them and is not easy to
    /// guess.
    #[test]
    fn five_familiar_words_are_suggested() {
        assert_eq!(WORDS.lines().count(), 7772);
        assert!(WORDS
            .lines()
            .all(|w| w.len() >= 3 && w.bytes().all(|b| b.is_ascii_lowercase())));
        let (a, b) = (suggest_passphrase().unwrap(), suggest_passphrase().unwrap());
        assert!(a.split('-').count() == SUGGESTED && a != b && !sealedoff_engine::easy::weak(&a));
    }

    /// Each time a folder is set aside it gets the next free number, and keeps its content.
    #[test]
    fn a_folder_nobody_can_open_is_set_aside_whole() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("SealedOff");
        for n in 1..3 {
            std::fs::create_dir(&state).unwrap();
            std::fs::write(state.join("spaces.json"), "kept").unwrap();
            let to = set_aside(&state).unwrap();
            assert!(to.ends_with(format!("SealedOff (set aside {n})")) && !state.exists());
            assert_eq!(std::fs::read(to.join("spaces.json")).unwrap(), b"kept");
        }
    }
}
