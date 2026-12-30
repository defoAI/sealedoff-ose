// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sets the language, the region and the time zone that a Space's apps see, and installs their
//! translations in a builder VM.
//!
//! Alpine keeps an app's translations in packages of their own (`…-lang`), and LibreOffice's in one
//! package for each language. It has none for Firefox and Thunderbird. Those come from Mozilla as
//! language packs, which are kept in the image and given to the program by a policy file, so that
//! the browser itself fetches nothing.
//!
//! How it works:
//! 1. [`translate`] runs while a template is built. It adds and removes the packages, then
//!    downloads Mozilla's packs for the versions that are installed.
//! 2. [`tell`] runs when a Space starts. It keeps the variables that every app is started with, and
//!    writes the policy files that point to the packs.
//!
//! Where it fits:
//! - `agent.rs` calls [`tell`] for the message `Language`, and `packages.rs` calls [`translate`].
//!   `launch.rs` asks [`env`] for the variables.
//! - The list of languages is in `crates/protocol/src/languages.rs`.

use crate::children::Start;
use crate::sys::{locked, PATH};
use sealedoff_protocol::languages::{language, Language, PLAIN};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// Where Mozilla's packs are in an image, by program and version. A pack is made for one version,
/// so the pack of an older one is never given to a newer program.
const PACKS: &str = "/usr/share/sealedoff/languages";
/// Where the image keeps its time zones, from the package `tzdata`.
const ZONES: &str = "/usr/share/zoneinfo";
/// Where the C library finds the names of days and months, from the package `musl-locales`.
const LOCALES: &str = "/usr/share/i18n/locales/musl";
/// Mozilla's servers. The first has the current versions, the second has every version.
const HOSTS: [&str; 2] = ["releases.mozilla.org", "archive.mozilla.org"];

/// The variables that every app started from now on gets.
static ENV: Mutex<Vec<(&'static str, String)>> = Mutex::new(Vec::new());

/// Returns the language and time zone variables to start an app with.
pub fn env() -> Vec<(&'static str, String)> {
    locked(&ENV).clone()
}

/// Returns the variables for a language, a region and a time zone.
///
/// `LANG` alone names the language: the C library here does not read `LANGUAGE`, and finds `de`
/// from `de_AT` by itself. `has_zone` says whether the image knows the time zone; an image built
/// before SealedOff installed `tzdata` does not.
fn vars(tag: &str, locale: &str, zone: &str, has_zone: bool) -> Vec<(&'static str, String)> {
    let mut v = vec![
        ("LANG", format!("{locale}.UTF-8")),
        ("MUSL_LOCPATH", LOCALES.into()),
        // The language of Files.
        ("SEALEDOFF_WORDS", tag.into()),
    ];
    if has_zone || zone == "UTC" {
        v.push(("TZ", zone.into()));
    }
    v
}

/// Sets the language `tag`, the region `locale` and the time zone `zone` for this Space's apps.
///
/// Apps that are started from now on get them. An unknown `tag` changes nothing.
pub fn tell(tag: &str, locale: &str, zone: &str) {
    let Some(l) = language(tag) else { return };
    let file = Path::new(ZONES).join(zone);
    let v = vars(tag, locale, zone, file.is_file());
    *locked(&ENV) = v;
    // In a builder the files below would become part of the template, so they are written in a
    // Space only, where the root disk is thrown away at every stop.
    if !crate::user::has_home() {
        return;
    }
    // For a program that asks the system for the time zone, and not its own environment.
    let _ = fs::remove_file("/etc/localtime");
    if file.is_file() {
        let _ = std::os::unix::fs::symlink(&file, "/etc/localtime");
    }
    // Give each of Mozilla's programs its policy, with the pack for its version when there is one.
    for (dir, products) in [
        ("/etc/firefox", &[&FIREFOX, &ESR][..]),
        ("/etc/firefox-esr", &[&ESR]),
        ("/etc/thunderbird", &[&THUNDERBIRD]),
    ] {
        let found = products.iter().find_map(|p| {
            let pack = pack_in(&Path::new(PACKS).join(p.package), l.mozilla)?;
            Some((*p, pack))
        });
        let text = policies(l, found.as_ref().map(|(p, f)| (*p, f.as_path())));
        let dir = Path::new(dir).join("policies");
        if let Err(e) =
            fs::create_dir_all(&dir).and_then(|_| fs::write(dir.join("policies.json"), text))
        {
            eprintln!("sealedoff-agent: {}: {e}", dir.display());
        }
    }
}

/// One of Mozilla's programs that Alpine packages.
struct Product {
    /// Alpine's package, which is also the name of its folder under [`PACKS`].
    package: &'static str,
    /// Its folder on Mozilla's servers, and the end of its packs' ids.
    name: &'static str,
    /// What Mozilla writes after the version number.
    suffix: &'static str,
}

/// Firefox, as released every few weeks.
static FIREFOX: Product = Product {
    package: "firefox",
    name: "firefox",
    suffix: "",
};
/// Firefox's extended support release.
static ESR: Product = Product {
    package: "firefox-esr",
    name: "firefox",
    suffix: "esr",
};
/// Thunderbird, the mail program.
static THUNDERBIRD: Product = Product {
    package: "thunderbird",
    name: "thunderbird",
    suffix: "",
};

/// Returns the pack for the language `mozilla` in a program's folder. `None` when there is none.
fn pack_in(dir: &Path, mozilla: &str) -> Option<PathBuf> {
    if mozilla.is_empty() {
        return None;
    }
    let name = format!("{mozilla}.xpi");
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path().join(&name))
        .find(|p| p.is_file())
}

/// Returns the text of a policy file, which sets the language a program speaks and tells to web
/// sites.
///
/// The language is always written, English too, because a profile keeps the last language it was
/// given when the policy names none.
fn policies(l: &Language, pack: Option<(&Product, &Path)>) -> String {
    let speak = if l.mozilla.is_empty() {
        PLAIN
    } else {
        l.mozilla
    };
    // The welcome page is drawn a moment before the pack is in use, and would offer to download it.
    // The second setting turns that offer off.
    let settings = pack.map_or(String::new(), |(p, file)| {
        format!(
            r#","ExtensionSettings":{{"langpack-{}@{}.mozilla.org":{{"installation_mode":"force_installed","install_url":"file://{}"}}}},"Preferences":{{"intl.multilingual.aboutWelcome.languageMismatchEnabled":{{"Value":false,"Status":"default"}}}}"#,
            l.mozilla,
            p.name,
            file.display()
        )
    });
    // Every part is a name from our list of languages or a path of ours, so nothing needs escaping.
    format!(r#"{{"policies":{{"RequestedLocales":["{speak}"]{settings}}}}}"#)
}

/// How the names of LibreOffice's translation packages begin.
const OFFICE: &str = "libreoffice-lang-";

/// Returns the packages to add and those to remove, so that this image's apps speak `languages`.
/// `db` is apk's database of installed packages.
fn packages(db: &str, languages: &[String]) -> (Vec<String>, Vec<String>) {
    let has = crate::apps::package_versions(db);
    let known: Vec<&Language> = languages.iter().filter_map(|t| language(t)).collect();
    // Every Space needs the time zones, for its clock.
    let mut want: Vec<String> = vec!["tzdata".into()];
    // English apps are in English everywhere, except for the British spelling of a few buttons.
    let foreign = known.iter().any(|l| !l.tag.starts_with("en"));
    if foreign {
        // The package `lang` makes apk install the translations of every installed app, and the C
        // library's.
        want.push("lang".into());
        for (part, brings) in [
            // How other languages write dates and sort words, for the browser and the office
            // programs, and the texts of Qt's own dialogs.
            ("icu-libs", "icu-data-full"),
            ("qt6-qtbase", "qt6-qttranslations"),
        ] {
            if has.contains_key(part) {
                want.push(brings.into());
            }
        }
    }
    if has.contains_key("libreoffice-common") {
        want.extend(
            known
                .iter()
                .filter(|l| !l.office.is_empty())
                .map(|l| format!("{OFFICE}{}", l.office)),
        );
    }
    let wanted: HashSet<&str> = want.iter().map(String::as_str).collect();
    let mut gone: Vec<String> = has
        .keys()
        .filter(|p| p.starts_with(OFFICE) || *p == "lang")
        // LibreOffice needs its American English even when it speaks another language.
        .filter(|p| !wanted.contains(p.as_str()) && !p.ends_with("-en_us"))
        .map(|p| p.to_string())
        .collect();
    gone.sort();
    want.retain(|p| !has.contains_key(p.as_str()));
    (want, gone)
}

/// One of Mozilla's language packs that this image must hold.
#[derive(Debug, PartialEq, Eq)]
struct Pack {
    /// Where the pack is kept, relative to [`PACKS`].
    file: PathBuf,
    /// Where the pack is on each of [`HOSTS`]. It is the same for every processor, so the path for
    /// x86-64 is used.
    path: String,
}

/// Returns the packs that the installed versions of Mozilla's programs need for `languages`.
fn packs(db: &str, languages: &[String]) -> Vec<Pack> {
    let has = crate::apps::package_versions(db);
    let mut all = Vec::new();
    for p in [&FIREFOX, &ESR, &THUNDERBIRD] {
        let Some(v) = has.get(p.package) else {
            continue;
        };
        // Alpine's version "160.0-r0" is Mozilla's 160.0.
        let v = v.split("-r").next().unwrap_or(v);
        if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            continue;
        }
        for l in languages.iter().filter_map(|t| language(t)) {
            if l.mozilla.is_empty() {
                continue;
            }
            all.push(Pack {
                file: Path::new(p.package)
                    .join(v)
                    .join(format!("{}.xpi", l.mozilla)),
                path: format!(
                    "pub/{}/releases/{v}{}/linux-x86_64/xpi/{}.xpi",
                    p.name, p.suffix, l.mozilla
                ),
            });
        }
    }
    all
}

/// Deletes everything under `dir` that is neither in `keep` nor a folder on the way to it.
fn tidy(dir: &Path, keep: &HashSet<PathBuf>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if keep.iter().any(|k| k.starts_with(&p)) {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                tidy(&p, keep);
            }
        } else if e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = fs::remove_dir_all(&p);
        } else {
            let _ = fs::remove_file(&p);
        }
    }
}

/// How the download of a pack ended, when nothing went wrong.
enum Got {
    There,
    /// Mozilla has no translation of this program into this language.
    None,
}

/// Downloads `path` to `to` from the first of [`HOSTS`] that has it.
///
/// TLS makes sure that it comes from Mozilla, and the program checks Mozilla's signature on the
/// pack before using it.
fn fetch(path: &str, to: &Path) -> Result<Got, String> {
    let part = to.with_extension("part");
    for host in HOSTS {
        let url = crate::mirror::through(&format!("https://{host}/{path}"));
        let out = Command::new("wget")
            .args(["-T", "60", "-O"])
            .arg(&part)
            .arg(&url)
            .env("PATH", PATH)
            .stdin(Stdio::null())
            .run_for_output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            // The Space's user has to be able to read it.
            use std::os::unix::fs::PermissionsExt;
            return fs::set_permissions(&part, fs::Permissions::from_mode(0o644))
                .and_then(|_| fs::rename(&part, to))
                .map(|_| Got::There)
                .map_err(|e| e.to_string());
        }
        let _ = fs::remove_file(&part);
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        if !said.contains(" 404") {
            return Err(format!("{url}: {}", said.lines().last().unwrap_or("")));
        }
    }
    Ok(Got::None)
}

/// Makes this image's apps speak `languages`, and removes the translations into any other language
/// but English. For a builder VM only.
///
/// `apk` runs the package manager with the arguments it is given. `step` is told how many of the
/// packs are done, and how many there are.
pub fn translate(
    languages: &[String],
    apk: &mut dyn FnMut(&[&str]) -> Result<(), String>,
    step: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    if crate::user::has_home() {
        return Err("translations are a builder's".into());
    }
    let read = || fs::read_to_string("/lib/apk/db/installed").unwrap_or_default();
    let (add, remove) = packages(&read(), languages);
    let run = |apk: &mut dyn FnMut(&[&str]) -> Result<(), String>, what: &str, p: &[String]| {
        if p.is_empty() {
            return Ok(());
        }
        let mut args = vec![what, "--no-progress"];
        args.extend(p.iter().map(String::as_str));
        apk(&args)
    };
    run(apk, "del", &remove)?;
    run(apk, "add", &add)?;
    let packs = packs(&read(), languages);
    let base = Path::new(PACKS);
    tidy(base, &packs.iter().map(|p| base.join(&p.file)).collect());
    let n = packs.len() as u64;
    for (i, p) in packs.iter().enumerate() {
        step(i as u64, n);
        let to = base.join(&p.file);
        if to.is_file() {
            continue;
        }
        let dir = to.parent().unwrap_or(base);
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        if let Got::None = fetch(&p.path, &to)? {
            eprintln!("sealedoff-agent: no translation at {}", p.path);
        }
    }
    step(n, n);
    crate::sys::sync();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(t: &[&str]) -> Vec<String> {
        t.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn apps_are_told_a_language_and_a_clock_and_no_more() {
        assert_eq!(
            vars("de", "de_AT", "Europe/Vienna", true),
            [
                ("LANG", "de_AT.UTF-8".to_string()),
                ("MUSL_LOCPATH", LOCALES.to_string()),
                ("SEALEDOFF_WORDS", "de".to_string()),
                ("TZ", "Europe/Vienna".to_string()),
            ]
        );
        // An image without the time zones gets no `TZ`, because nothing in it would understand the
        // name.
        assert!(!vars("de", "de_AT", "Europe/Vienna", false)
            .iter()
            .any(|v| v.0 == "TZ"));
        // A Space that hides who its user is names no place.
        let hidden = vars("en-US", "en_US", "UTC", false);
        assert!(hidden.contains(&("LANG", "en_US.UTF-8".into())));
        assert!(hidden.contains(&("TZ", "UTC".into())));
        assert!(hidden.contains(&("SEALEDOFF_WORDS", "en-US".into())));
    }

    #[test]
    fn a_browser_is_always_told_its_language() {
        assert_eq!(
            policies(language("en-US").unwrap(), None),
            r#"{"policies":{"RequestedLocales":["en-US"]}}"#
        );
        let file = Path::new("/usr/share/sealedoff/languages/firefox/160.0/zh-CN.xpi");
        let text = policies(language("zh-Hans").unwrap(), Some((&FIREFOX, file)));
        assert_eq!(
            text,
            r#"{"policies":{"RequestedLocales":["zh-CN"],"ExtensionSettings":{"langpack-zh-CN@firefox.mozilla.org":{"installation_mode":"force_installed","install_url":"file:///usr/share/sealedoff/languages/firefox/160.0/zh-CN.xpi"}},"Preferences":{"intl.multilingual.aboutWelcome.languageMismatchEnabled":{"Value":false,"Status":"default"}}}}"#
        );
    }

    const EVERYDAY: &str = "P:firefox\nV:160.0-r0\n\nP:thunderbird\nV:151.0.1-r2\n\nP:icu-libs\nV:78.1-r0\n\nP:libreoffice-common\nV:25.8.7.3-r0\n\nP:libreoffice-lang-fr\nV:25.8.7.3-r0\n\nP:libreoffice-lang-en_us\nV:25.8.7.3-r0\n";

    #[test]
    fn an_image_gets_the_translations_of_the_apps_it_holds() {
        let (add, remove) = packages(EVERYDAY, &tags(&["de", "pt-BR"]));
        assert_eq!(
            add,
            [
                "tzdata",
                "lang",
                "icu-data-full",
                "libreoffice-lang-de",
                "libreoffice-lang-pt_br"
            ]
        );
        assert_eq!(remove, ["libreoffice-lang-fr"]);
        // English needs the time zones alone, and what other languages left is removed.
        let had = format!("{EVERYDAY}\nP:tzdata\nV:1\n\nP:lang\nV:1\n");
        let (add, remove) = packages(&had, &[]);
        assert!(add.is_empty());
        assert_eq!(remove, ["lang", "libreoffice-lang-fr"]);
        let (add, _) = packages(EVERYDAY, &tags(&["en-GB"]));
        assert_eq!(add, ["tzdata", "libreoffice-lang-en_gb"]);
        // Nothing is added for an app that is not installed.
        let (add, _) = packages("P:foot\nV:1\n", &tags(&["ja"]));
        assert_eq!(add, ["tzdata", "lang"]);
    }

    #[test]
    fn mozillas_packs_go_with_the_version_installed() {
        let all = packs(EVERYDAY, &tags(&["de"]));
        assert_eq!(
            all,
            [
                Pack {
                    file: "firefox/160.0/de.xpi".into(),
                    path: "pub/firefox/releases/160.0/linux-x86_64/xpi/de.xpi".into(),
                },
                Pack {
                    file: "thunderbird/151.0.1/de.xpi".into(),
                    path: "pub/thunderbird/releases/151.0.1/linux-x86_64/xpi/de.xpi".into(),
                },
            ]
        );
        let esr = packs("P:firefox-esr\nV:140.6.0-r0\n", &tags(&["ja"]));
        assert_eq!(
            esr[0].path,
            "pub/firefox/releases/140.6.0esr/linux-x86_64/xpi/ja.xpi"
        );
        assert!(packs(EVERYDAY, &tags(&["en-US"])).is_empty());
        assert!(packs("P:firefox\nV:../x-r0\n", &tags(&["de"])).is_empty());
    }

    #[test]
    fn packs_nothing_asks_for_go() {
        let dir = std::env::temp_dir().join(format!("sealedoff-packs-{}", std::process::id()));
        let at = |p: &str| dir.join(p);
        for p in [
            "firefox/159.0/de.xpi",
            "firefox/160.0/de.xpi",
            "firefox/160.0/fr.xpi",
        ] {
            fs::create_dir_all(at(p).parent().unwrap()).unwrap();
            fs::write(at(p), "x").unwrap();
        }
        tidy(&dir, &[at("firefox/160.0/de.xpi")].into());
        assert!(!at("firefox/159.0").exists() && !at("firefox/160.0/fr.xpi").exists());
        assert_eq!(
            pack_in(&at("firefox"), "de"),
            Some(at("firefox/160.0/de.xpi"))
        );
        assert_eq!(pack_in(&at("firefox"), "fr"), None);
        assert_eq!(pack_in(&at("firefox"), ""), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
