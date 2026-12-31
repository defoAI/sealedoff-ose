// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads which apps a system image holds, and which ones its repository offers.
//!
//! The sources are `.desktop` files and their `Exec` lines, apk's signed index and its database of
//! installed packages, and the repository's AppStream catalog. This file only parses text, so it is
//! tested on any computer. Everything it reads belongs to the guest, and the host checks each
//! record again (`sealedoff_protocol::Validate`): this side has to be correct, but is not trusted.
//!
//! How it works:
//! - [`parse_desktop`], [`exec_argv`] and [`installed_apps`] read what is installed.
//! - [`package_versions`], [`package_changes`] and [`file_owners`] read apk's database.
//! - [`read_index_archive`], [`index_packages`] and [`parse_catalog_with_icons`] read what the
//!   repository offers.
//!
//! Where it fits:
//! - Used by `catalog.rs` and `packages.rs` in a builder VM, by `launch.rs` and `elsewhere.rs` to
//!   start an app, and by `language.rs`.

use sealedoff_protocol::{
    app_id_ok, package_ok, tool_command_ok, CatalogEntry, InstalledApp, ToolEntry, Translated,
    CATALOG_LANGUAGES, MAX_APP_NAME, MAX_SUMMARY, MAX_TOOL_COMMANDS,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, Read};

/// Where apps put their `.desktop` files.
pub const APPLICATIONS: &str = "/usr/share/applications";
/// The name given as the owner of files that SealedOff itself put in the base image.
pub const BASE_PACKAGE: &str = "sealedoff-base";
/// The id of the agent's own entry, "In a throwaway". It opens files and links, and is never listed
/// as an app.
pub const THROWAWAY_ID: &str = "sealedoff-throwaway";
/// The id of Files. It is in every Space, so a Space has no switch for it.
pub const FILES_ID: &str = "sealedoff.files";
/// How the id of a kit's entry begins. The kit writes the file `sealedoff-kit-<kit>.desktop`, which
/// no package owns. It is listed as belonging to `kit-<kit>`, so a Space can switch it on.
pub const KIT_ENTRY: &str = "sealedoff-kit-";

/// Returns the owner of an entry: the package that owns its file, the kit for a kit's own entry,
/// and otherwise the base image.
pub fn entry_owner(id: &str, path: &str, owners: &HashMap<String, String>) -> String {
    if let Some(owner) = owners.get(path) {
        return owner.clone();
    }
    match id.strip_prefix(KIT_ENTRY) {
        // A kit may have more entries, named `sealedoff-kit-<kit>.<name>`.
        Some(kit) if !kit.is_empty() && !kit.starts_with('.') => {
            format!("kit-{}", kit.split('.').next().unwrap_or(kit))
        }
        _ => BASE_PACKAGE.to_string(),
    }
}

/// What SealedOff needs from a `.desktop` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    pub name: String,
    /// The command line, as the entry gives it.
    pub exec: String,
    /// Whether to offer the app. False for an entry with `NoDisplay` or `Hidden`, for an app that
    /// needs a terminal, and for an entry that is not an application.
    pub shown: bool,
    /// Whether the app can be started: an application that needs no terminal and is not `Hidden`,
    /// which means deleted. It may still be `NoDisplay`, like a viewer that is only started to open
    /// a file.
    pub runnable: bool,
    /// The file types it opens (`MimeType`).
    pub mime_types: Vec<String>,
    pub categories: Vec<String>,
}

/// Reads the `[Desktop Entry]` group of a `.desktop` file. Translated keys are ignored.
pub fn parse_desktop(text: &str) -> Option<DesktopEntry> {
    let mut in_entry = false;
    let mut keys: HashMap<&str, &str> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            // `Name[de]=…` is a translation; only the plain key is wanted.
            keys.entry(k.trim()).or_insert(v.trim());
        }
    }
    let name = clean(keys.get("Name")?, MAX_APP_NAME)?;
    let exec = keys.get("Exec")?.to_string();
    let yes = |k: &str| keys.get(k).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let runnable =
        keys.get("Type").copied() == Some("Application") && !yes("Hidden") && !yes("Terminal");
    let shown = runnable && !yes("NoDisplay");
    let list = |k: &str| -> Vec<String> {
        keys.get(k)
            .map(|v| {
                v.split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    Some(DesktopEntry {
        name,
        exec,
        shown,
        runnable,
        mime_types: list("MimeType"),
        categories: list("Categories"),
    })
}

/// Returns an `Exec` line as an argv: quoted arguments are kept whole, field codes (`%u`, `%F`, …)
/// are dropped, and `%%` becomes `%`. The host never sends a command; only what the image's own
/// entry says is run.
pub fn exec_argv(exec: &str) -> Vec<String> {
    exec_tokens(exec)
        .into_iter()
        .filter(|a| !(a.len() == 2 && a.starts_with('%') && a != "%%"))
        .map(|a| a.replace("%%", "%"))
        .filter(|a| !a.is_empty())
        .collect()
}

/// Splits an `Exec` line into its arguments as they are written, with the field codes still in
/// them.
pub fn exec_tokens(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(cur);
    }
    args
}

/// Returns the Wayland plugins that are missing for the Qt versions an image holds. `db` is apk's
/// database of installed packages, with one `P:<name>` line for each package.
pub fn wayland_plugins_missing(db: &str) -> Vec<&'static str> {
    let has = |name: &str| db.lines().any(|l| l.strip_prefix("P:") == Some(name));
    [
        ("qt5-qtbase", "qt5-qtwayland"),
        ("qt6-qtbase", "qt6-qtwayland"),
    ]
    .into_iter()
    .filter(|(qt, plugin)| has(qt) && !has(plugin))
    .map(|(_, plugin)| plugin)
    .collect()
}

/// Returns the sound server when an image with windowed apps lacks it. An appliance has no such
/// apps, so it needs no sound server.
pub fn sound_missing(db: &str) -> Option<&'static str> {
    let has = |name: &str| db.lines().any(|l| l.strip_prefix("P:") == Some(name));
    (has("wayland-libs-client") && !has("pulseaudio")).then_some("pulseaudio")
}

/// Returns the version of each installed package, from apk's database.
pub fn package_versions(db: &str) -> BTreeMap<String, String> {
    let mut versions = BTreeMap::new();
    let mut pkg = None;
    for line in db.lines() {
        if let Some(p) = line.strip_prefix("P:") {
            pkg = Some(p.to_string());
        } else if let (Some(v), Some(p)) = (line.strip_prefix("V:"), pkg.take()) {
            versions.insert(p, v.to_string());
        }
    }
    versions
}

/// Returns what an update changed, from apk's database before and after it, sorted by name. A
/// package that is new has no `old` version, and one that is gone has no `new` version. Names the
/// protocol would refuse are left out.
pub fn package_changes(before: &str, after: &str) -> Vec<sealedoff_protocol::PackageChange> {
    let (before, after) = (package_versions(before), package_versions(after));
    let names: std::collections::BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    names
        .into_iter()
        .map(|name| sealedoff_protocol::PackageChange {
            name: name.clone(),
            old: before.get(name).cloned().unwrap_or_default(),
            new: after.get(name).cloned().unwrap_or_default(),
        })
        .filter(|c| c.old != c.new && c.ok())
        .collect()
}

/// Returns the package that owns each file, from apk's database of installed packages
/// (`/lib/apk/db/installed`).
pub fn file_owners(db: &str) -> HashMap<String, String> {
    let mut owners = HashMap::new();
    let (mut pkg, mut dir) = (String::new(), String::new());
    for line in db.lines() {
        if let Some(p) = line.strip_prefix("P:") {
            pkg = p.to_string();
            dir.clear();
        } else if let Some(d) = line.strip_prefix("F:") {
            dir = d.to_string();
        } else if let Some(f) = line.strip_prefix("R:") {
            owners.insert(format!("/{dir}/{f}"), pkg.clone());
        }
    }
    owners
}

/// Returns the apps installed in this image: every `.desktop` entry under `dir` that is to be
/// shown, by name.
pub fn installed_apps(dir: &str, owners: &HashMap<String, String>) -> Vec<InstalledApp> {
    let mut apps: BTreeMap<String, InstalledApp> = BTreeMap::new();
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    for e in read.flatten() {
        let file = e.file_name().to_string_lossy().into_owned();
        let Some(id) = file.strip_suffix(".desktop") else {
            continue;
        };
        if !app_id_ok(id) || id == THROWAWAY_ID || id == FILES_ID {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        let Some(entry) = parse_desktop(&text).filter(|d| d.shown) else {
            continue;
        };
        let path = format!("{dir}/{file}");
        let package = entry_owner(id, &path, owners);
        if !package_ok(&package) {
            continue;
        }
        apps.insert(
            id.to_string(),
            InstalledApp {
                id: id.to_string(),
                name: entry.name,
                package,
            },
        );
    }
    let mut out: Vec<InstalledApp> = apps.into_values().collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Returns the package names in an APKINDEX, the text inside the signed `APKINDEX.tar.gz`.
pub fn index_packages(index: &str) -> HashSet<String> {
    index
        .lines()
        .filter_map(|l| l.strip_prefix("P:"))
        .map(str::to_string)
        .collect()
}

/// The endings of packages that are parts of another one: documentation, translations, and what an
/// init system or a shell needs of it. Nobody asks for these by name.
const PARTS: &[&str] = &[
    "-doc",
    "-dbg",
    "-lang",
    "-pyc",
    "-openrc",
    "-systemd",
    "-udev",
    "-bash-completion",
    "-zsh-completion",
    "-fish-completion",
    "-vim",
    "-static",
];

/// Returns the packages in these package indexes that a user may look for, sorted by name and each
/// once: with its description, its commands, and the other names it goes by. A field that is not in
/// its form is left out.
pub fn tools(indexes: &[String]) -> Vec<ToolEntry> {
    let mut all = std::collections::BTreeMap::new();
    for package in indexes.iter().flat_map(|i| i.split("\n\n")) {
        let field = |k: &str| package.lines().find_map(|l| l.strip_prefix(k));
        let Some(name) = field("P:").filter(|n| package_ok(n)) else {
            continue;
        };
        if PARTS.iter().any(|e| name.ends_with(e)) {
            continue;
        }
        let mut commands: Vec<String> = Vec::new();
        for provided in field("p:").unwrap_or_default().split(' ') {
            let provided = provided.split('=').next().unwrap_or_default();
            let c = provided.strip_prefix("cmd:").unwrap_or(provided);
            // A library's file is nothing that a user types.
            let good = !provided.contains(':') || provided.starts_with("cmd:");
            if good && c != name && tool_command_ok(c) && !commands.iter().any(|x| x == c) {
                commands.push(c.to_string());
            }
        }
        commands.truncate(MAX_TOOL_COMMANDS);
        let entry = ToolEntry {
            name: name.to_string(),
            summary: field("T:")
                .and_then(|t| clean(t, MAX_SUMMARY))
                .unwrap_or_default(),
            commands,
        };
        if entry.ok() {
            all.entry(entry.name.clone()).or_insert(entry);
        }
    }
    all.into_values().collect()
}

/// Returns the `APKINDEX` text from an `APKINDEX.tar.gz` that apk has downloaded and checked. The
/// file is two gzip streams back to back: an archive with the signature, then the archive with the
/// index.
pub fn read_index_archive(gz: impl Read) -> std::io::Result<String> {
    let mut index = None;
    crate::tar::read(gz, |name, data| {
        if name == "APKINDEX" {
            index = Some(String::from_utf8_lossy(data).into_owned());
        }
        index.is_none()
    })?;
    index.ok_or_else(|| std::io::Error::other("no APKINDEX in the archive"))
}

/// Returns `s` as one line of text to display: without control characters, and cut to `max` bytes
/// on a character boundary. `None` when nothing is left.
fn clean(s: &str, max: usize) -> Option<String> {
    let mut out = String::new();
    for ch in s.split_whitespace().collect::<Vec<_>>().join(" ").chars() {
        if ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > max {
            break;
        }
        out.push(ch);
    }
    (!out.is_empty()).then_some(out)
}

/// Returns the language of SealedOff that a catalog's `xml:lang` stands for (`pt_BR`, `zh_TW`,
/// `de`), if there is one. Another country's form of a language (`de_AT`) is left out, because the
/// plain form may still follow it.
fn our_language(tag: &str) -> Option<&'static str> {
    let tag = tag.replace('_', "-");
    let ours = match tag.as_str() {
        "zh-CN" | "zh-Hans-CN" => "zh-Hans",
        "zh-TW" | "zh-Hant-TW" => "zh-Hant",
        t => t,
    };
    CATALOG_LANGUAGES.into_iter().find(|l| *l == ours)
}

/// Returns the desktop applications in an AppStream catalog whose package is in `packages` (the
/// signed index), one per `.desktop` id, sorted by their English names.
#[cfg(test)]
pub fn parse_catalog(xml: impl BufRead, packages: &HashSet<String>) -> Vec<CatalogEntry> {
    parse_catalog_with_icons(xml, packages)
        .into_iter()
        .map(|(e, _)| e)
        .collect()
}

/// Returns whether `name` is a safe name for an icon file in the catalog's icon archive
/// (`firefox_firefox.png`): a plain file name, never a path.
pub fn icon_file_ok(name: &str) -> bool {
    name.len() <= 200
        && name.ends_with(".png")
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

/// Returns the desktop applications in an AppStream catalog whose package is in `packages` (the
/// signed index), one for each `.desktop` id, sorted by their English names. Each comes with the
/// name of its cached 64×64 icon file, when the catalog names one.
pub fn parse_catalog_with_icons(
    xml: impl BufRead,
    packages: &HashSet<String>,
) -> Vec<(CatalogEntry, Option<String>)> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut out: BTreeMap<String, (CatalogEntry, Option<String>)> = BTreeMap::new();
    let mut at = Reading::default();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(e)) => at.start(&e),
            Ok(Event::Text(t)) => at.text(&String::from_utf8_lossy(t.as_ref())),
            Ok(Event::GeneralRef(r)) => {
                if let Some(c) = character(&String::from_utf8_lossy(r.as_ref())) {
                    at.text(c.encode_utf8(&mut [0; 4]));
                }
            }
            Ok(Event::End(e)) => {
                if let Some(c) = at.end(e.name().as_ref()) {
                    let icon = c.icon.clone();
                    if let Some(entry) = c.entry(packages) {
                        out.entry(entry.id.clone()).or_insert((entry, icon));
                    }
                }
            }
            Ok(_) => {}
        }
        buf.clear();
    }
    let mut v: Vec<(CatalogEntry, Option<String>)> = out.into_values().collect();
    v.sort_by(|(a, _), (b, _)| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.cmp(&b.id))
    });
    v
}

/// Returns the character a reference in XML stands for (`&amp;`, `&#x2019;`), by what is between
/// its `&` and `;`.
fn character(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        n => n
            .strip_prefix("#x")
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .or_else(|| n.strip_prefix('#').and_then(|d| d.parse().ok()))
            .and_then(char::from_u32),
    }
}

/// How far the reading of a catalog has come: how deep in the XML, in which component, and in which
/// of its elements.
#[derive(Default)]
struct Reading {
    depth: usize,
    comp: Option<Component>,
    field: Option<Field>,
}

/// The element whose text is being collected.
struct Field {
    name: Vec<u8>,
    depth: usize,
    /// The element's `xml:lang`, when it is a translation.
    lang: Option<String>,
    /// True for a `<launchable type="desktop-id">`.
    desktop_id: bool,
    /// True for an `<icon type="cached">` of 64 pixels, or one that gives no size.
    cached_icon: bool,
    /// The text collected so far.
    text: String,
}

impl Reading {
    /// Notes that an element has begun: a component, or a field inside one.
    fn start(&mut self, e: &quick_xml::events::BytesStart<'_>) {
        self.depth += 1;
        let name = e.name().as_ref().to_vec();
        let attr = |k: &[u8]| {
            e.attributes()
                .flatten()
                .find(|a| a.key.as_ref() == k)
                .map(|a| String::from_utf8_lossy(&a.value).into_owned())
        };
        if name == b"component" && self.depth == 2 {
            self.comp = Some(Component {
                desktop: attr(b"type").as_deref() == Some("desktop-application"),
                ..Default::default()
            });
        } else if self.comp.is_some() {
            self.field = Some(Field {
                name,
                depth: self.depth,
                lang: attr(b"xml:lang"),
                desktop_id: attr(b"type").as_deref() == Some("desktop-id"),
                cached_icon: attr(b"type").as_deref() == Some("cached")
                    && attr(b"width").is_none_or(|w| w == "64"),
                text: String::new(),
            });
        }
    }

    /// Adds text to the element that is being collected, if there is one.
    fn text(&mut self, text: &str) {
        if let Some(f) = self.field.as_mut() {
            f.text.push_str(text);
        }
    }

    /// Notes that the element `name` has ended. Returns the component when that is what ended.
    fn end(&mut self, name: &[u8]) -> Option<Component> {
        let depth = self.depth;
        self.depth = depth.saturating_sub(1);
        if name == b"component" && depth == 2 {
            return self.comp.take();
        }
        if let (Some(c), Some(f)) = (self.comp.as_mut(), self.field.take()) {
            if f.depth == depth && f.name == name {
                c.take(&f);
            }
        }
        None
    }
}

/// One `<component>`, as far as it has been read. When an element comes more than once, the first
/// counts.
#[derive(Default)]
struct Component {
    /// Whether it is a desktop application.
    desktop: bool,
    name: Option<String>,
    summary: Option<String>,
    /// Its name and summary in the languages SealedOff speaks.
    translated: BTreeMap<&'static str, Translated>,
    package: Option<String>,
    /// The name of its `.desktop` file.
    launchable: Option<String>,
    categories: Vec<String>,
    /// The file name of its cached icon.
    icon: Option<String>,
}

impl Component {
    /// Keeps the text of `f`, an element that has ended, if it is one the catalog entry needs. The
    /// depth tells the component's own name from that of something inside it.
    fn take(&mut self, f: &Field) {
        let text = f.text.trim().to_string();
        match (f.name.as_slice(), f.lang.as_deref(), f.depth) {
            (b"name", None, 3) => {
                self.name.get_or_insert(text);
            }
            (b"summary", None, 3) => {
                self.summary.get_or_insert(text);
            }
            (b"name", Some(lang), 3) => {
                if let (Some(lang), Some(text)) = (our_language(lang), clean(&text, MAX_APP_NAME)) {
                    let own = self.translated.entry(lang).or_default();
                    own.name.get_or_insert(text);
                }
            }
            (b"summary", Some(lang), 3) => {
                if let (Some(lang), Some(text)) = (our_language(lang), clean(&text, MAX_SUMMARY)) {
                    let own = self.translated.entry(lang).or_default();
                    own.summary.get_or_insert(text);
                }
            }
            (b"pkgname", _, 3) => {
                self.package.get_or_insert(text);
            }
            (b"launchable", _, 3) if f.desktop_id => {
                self.launchable.get_or_insert(text);
            }
            (b"category", _, 4) if self.categories.len() < 4 => self.categories.push(text),
            (b"icon", _, 3) if f.cached_icon && icon_file_ok(&text) => {
                self.icon.get_or_insert(text);
            }
            _ => {}
        }
    }

    /// Returns the catalog entry for this component, if it is an app whose package is in
    /// `packages`.
    fn entry(self, packages: &HashSet<String>) -> Option<CatalogEntry> {
        if !self.desktop {
            return None;
        }
        let package = self.package?;
        if !package_ok(&package) || !packages.contains(&package) {
            return None;
        }
        let id = self.launchable?.strip_suffix(".desktop")?.to_string();
        if !app_id_ok(&id) {
            return None;
        }
        let plain =
            |k: &String| k.len() <= 32 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        let entry = CatalogEntry {
            id,
            name: clean(&self.name?, MAX_APP_NAME)?,
            summary: self
                .summary
                .and_then(|s| clean(&s, MAX_SUMMARY))
                .unwrap_or_default(),
            package,
            categories: self.categories.into_iter().filter(plain).collect(),
            translated: self
                .translated
                .into_iter()
                .map(|(lang, t)| Translated {
                    lang: lang.into(),
                    ..t
                })
                .collect(),
        };
        entry.ok().then_some(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An update is described by what changed in apk's own database: each package's name, old
    /// version and new version.
    #[test]
    fn what_an_update_changed_is_read_from_apks_record() {
        let before = "P:firefox\nV:146.0-r0\nA:aarch64\n\nP:musl\nV:1.2.5-r9\n\nP:gone\nV:1-r0\n";
        let after = "P:firefox\nV:146.0.1-r0\n\nP:musl\nV:1.2.5-r9\n\nP:came\nV:2-r1\n";
        let change = |n: &str, o: &str, v: &str| sealedoff_protocol::PackageChange {
            name: n.into(),
            old: o.into(),
            new: v.into(),
        };
        assert_eq!(
            package_changes(before, after),
            [
                change("came", "", "2-r1"),
                change("firefox", "146.0-r0", "146.0.1-r0"),
                change("gone", "1-r0", ""),
            ]
        );
        assert!(package_changes(before, before).is_empty(), "nothing moved");
        assert!(package_changes("", "").is_empty());
        // A name the protocol would refuse is left out, so that it cannot make the whole answer
        // refused.
        let odd = "P:two words\nV:2\n\nP:fine\nV:2\n";
        let named: Vec<String> = package_changes("", odd)
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(named, ["fine"]);
    }

    #[test]
    fn a_qt_app_gets_its_wayland_plugin_once() {
        let db = "P:qt5-qtbase\nV:5.15\n\nP:keepassxc\nV:2.7.12\n";
        assert_eq!(wayland_plugins_missing(db), ["qt5-qtwayland"]);
        let both = "P:qt5-qtbase\n\nP:qt6-qtbase\n\nP:qt6-qtwayland\n";
        assert_eq!(wayland_plugins_missing(both), ["qt5-qtwayland"]);
        assert!(wayland_plugins_missing("P:qt5-qtbase\n\nP:qt5-qtwayland\n").is_empty());
        assert!(
            wayland_plugins_missing("P:firefox\n\nP:qt5-qtbase-x11\n").is_empty(),
            "no Qt, nothing added"
        );
    }

    #[test]
    fn only_an_image_with_windowed_apps_gets_the_sound_server() {
        let app = "P:firefox\n\nP:wayland-libs-client\n";
        assert_eq!(sound_missing(app), Some("pulseaudio"));
        assert_eq!(sound_missing(&format!("{app}\nP:pulseaudio\n")), None);
        assert_eq!(sound_missing("P:tor\n\nP:font-dejavu\n"), None);
    }

    #[test]
    fn a_desktop_entry_gives_its_plain_name_and_command() {
        let d = parse_desktop(
            "# c\n[Desktop Entry]\nName[de]=Feuerfuchs\nName=Firefox\nExec=/usr/lib/firefox/firefox %u\nType=Application\n\n[Desktop Action new-window]\nName=New Window\nExec=firefox --new-window\n",
        )
        .unwrap();
        assert_eq!(d.name, "Firefox");
        assert_eq!(d.exec, "/usr/lib/firefox/firefox %u");
        assert!(d.shown);
        let hidden =
            parse_desktop("[Desktop Entry]\nName=x\nExec=x\nType=Application\nNoDisplay=true\n")
                .unwrap();
        assert!(!hidden.shown);
        let term = parse_desktop(
            "[Desktop Entry]\nName=htop\nExec=htop\nType=Application\nTerminal=true\n",
        )
        .unwrap();
        assert!(!term.shown);
        assert!(parse_desktop("[Desktop Entry]\nExec=x\n").is_none());
    }

    #[test]
    fn exec_lines_become_argv_without_field_codes() {
        assert_eq!(exec_argv("/usr/bin/firefox %u"), ["/usr/bin/firefox"]);
        assert_eq!(
            exec_argv(r#"libreoffice --writer %U"#),
            ["libreoffice", "--writer"]
        );
        assert_eq!(
            exec_argv(r#""/opt/My App/run" --title "a \"b\"" 100%%"#),
            ["/opt/My App/run", "--title", "a \"b\"", "100%"]
        );
        assert_eq!(exec_argv("  foot  "), ["foot"]);
        assert!(exec_argv("%F").is_empty());
    }

    #[test]
    fn files_are_owned_by_their_package() {
        let db = "C:Q1x\nP:firefox\nV:146.0-r0\nF:usr/share/applications\nR:firefox.desktop\nF:usr/lib/firefox\nR:firefox\n\nP:foot\nF:usr/share/applications\nR:foot.desktop\nR:footclient.desktop\n";
        let o = file_owners(db);
        assert_eq!(o["/usr/share/applications/firefox.desktop"], "firefox");
        assert_eq!(o["/usr/share/applications/footclient.desktop"], "foot");
        assert_eq!(
            o.get("/usr/lib/firefox/firefox").map(String::as_str),
            Some("firefox")
        );
    }

    #[test]
    fn installed_apps_come_from_the_image_s_desktop_files() {
        let dir = std::env::temp_dir().join(format!("so-apps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let w = |n: &str, t: &str| std::fs::write(dir.join(n), t).unwrap();
        w(
            "firefox.desktop",
            "[Desktop Entry]\nName=Firefox\nExec=firefox\nType=Application\n",
        );
        w("foot-server.desktop", "[Desktop Entry]\nName=Foot Server\nExec=foot --server\nType=Application\nNoDisplay=true\n");
        w(
            "bad id.desktop",
            "[Desktop Entry]\nName=x\nExec=x\nType=Application\n",
        );
        w("dev.sealedoff.probe-client.desktop", "[Desktop Entry]\nName=Check app\nExec=/usr/libexec/sealedoff/probe-client\nType=Application\n");
        w("notes.txt", "x");
        w(
            "sealedoff-throwaway.desktop",
            &crate::elsewhere::desktop_entry(),
        );
        // Files is in every Space, so it is not listed as an app to switch on.
        w(
            "sealedoff.files.desktop",
            "[Desktop Entry]\nType=Application\nName=Files\nExec=/usr/libexec/sealedoff/files\n",
        );
        // A kit's own entry belongs to the kit.
        w(
            "sealedoff-kit-claude.desktop",
            "[Desktop Entry]\nType=Application\nName=Claude Code\nExec=foot claude\n",
        );
        // So does each further entry of the kit.
        w(
            "sealedoff-kit-dev.claude.desktop",
            "[Desktop Entry]\nType=Application\nName=Coding assistant\nExec=foot claude\n",
        );
        let d = dir.to_string_lossy().into_owned();
        let mut owners = HashMap::new();
        owners.insert(format!("{d}/firefox.desktop"), "firefox".to_string());
        let apps = installed_apps(&d, &owners);
        let got: Vec<(&str, &str, &str)> = apps
            .iter()
            .map(|a| (a.id.as_str(), a.name.as_str(), a.package.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("dev.sealedoff.probe-client", "Check app", BASE_PACKAGE),
                ("sealedoff-kit-claude", "Claude Code", "kit-claude"),
                ("sealedoff-kit-dev.claude", "Coding assistant", "kit-dev"),
                ("firefox", "Firefox", "firefox")
            ]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_catalog_keeps_signed_desktop_apps_with_our_languages() {
        let xml = r#"<?xml version="1.0"?>
<components version="0.16" origin="alpinelinux-v3.24-community">
<component type="desktop-application">
  <id>firefox.desktop</id>
  <name xml:lang="ar">فايرفوكس</name>
  <name>Firefox</name>
  <summary xml:lang="de">Im Internet surfen</summary>
  <summary>Browse the World Wide Web</summary>
  <summary xml:lang="pt">Navegue na Web de Portugal</summary>
  <summary xml:lang="pt_BR">Navegue na   Web</summary>
  <summary xml:lang="zh_TW">瀏覽網路</summary>
  <summary xml:lang="eo">Foliumu la reton</summary>
  <pkgname>firefox</pkgname>
  <launchable type="desktop-id">firefox.desktop</launchable>
  <icon type="stock">firefox</icon>
  <icon type="cached" width="128" height="128">firefox_firefox.png</icon>
  <icon type="cached" width="64" height="64">firefox_firefox.png</icon>
  <categories><category>Network</category><category>WebBrowser</category></categories>
  <releases><release version="1"><description><p><name>not mine</name></p></description></release></releases>
</component>
<component type="desktop-application">
  <id>evil</id><name>Evil</name><pkgname>not-in-index</pkgname>
  <launchable type="desktop-id">evil.desktop</launchable>
</component>
<component type="addon">
  <id>addon</id><name>Addon</name><pkgname>firefox</pkgname>
  <launchable type="desktop-id">addon.desktop</launchable>
</component>
<component type="desktop-application">
  <id>nolaunch</id><name>No launcher</name><pkgname>firefox</pkgname>
</component>
<component type="desktop-application">
  <id>org.gnome.Evince</id>
  <name>Document   Viewer &amp; more</name>
  <pkgname>evince</pkgname>
  <launchable type="desktop-id">org.gnome.Evince.desktop</launchable>
  <icon type="cached" width="64" height="64">../../etc/passwd</icon>
</component>
</components>"#;
        let packages: HashSet<String> = ["firefox", "evince"]
            .into_iter()
            .map(String::from)
            .collect();
        let c = parse_catalog(xml.as_bytes(), &packages);
        assert_eq!(c.len(), 2, "{c:?}");
        assert_eq!(c[0].id, "org.gnome.Evince");
        assert_eq!(c[0].name, "Document Viewer & more");
        assert_eq!(c[0].summary, "");
        assert_eq!(c[1].id, "firefox");
        assert_eq!(c[1].name, "Firefox");
        assert_eq!(c[1].summary, "Browse the World Wide Web");
        assert_eq!(c[1].categories, ["Network", "WebBrowser"]);
        assert!(c.iter().all(|e| e.ok()));
        // Only the languages SealedOff speaks are kept, each with what the catalog has for it; the
        // rest is in English.
        let langs: Vec<&str> = c[1].translated.iter().map(|t| t.lang.as_str()).collect();
        assert_eq!(langs, ["ar", "de", "pt-BR", "zh-Hant"]);
        let web = "Browse the World Wide Web";
        assert_eq!(c[1].said_in("ar"), ("فايرفوكس", web));
        assert_eq!(c[1].said_in("de"), ("Firefox", "Im Internet surfen"));
        assert_eq!(c[1].said_in("pt-BR"), ("Firefox", "Navegue na Web"));
        assert_eq!(c[1].said_in("zh-Hant"), ("Firefox", "瀏覽網路"));
        assert_eq!(c[1].said_in("en-GB"), ("Firefox", web));
        // The 64-pixel cached icon is chosen. A path is never accepted as an icon file.
        let icons: Vec<Option<String>> = parse_catalog_with_icons(xml.as_bytes(), &packages)
            .into_iter()
            .map(|(_, i)| i)
            .collect();
        assert_eq!(icons, [None, Some("firefox_firefox.png".to_string())]);
    }

    #[test]
    #[ignore = "needs a downloaded catalog: SEALEDOFF_APPSTREAM=…/Components-aarch64.xml(.gz)"]
    fn the_real_alpine_catalog_parses() {
        let path = std::env::var("SEALEDOFF_APPSTREAM").unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let reader: Box<dyn Read> = if path.ends_with(".gz") {
            Box::new(flate2::read::MultiGzDecoder::new(file))
        } else {
            Box::new(file)
        };
        let all = HashSet::from_iter(["firefox", "thunderbird", "gimp", "foot"].map(String::from));
        let c = parse_catalog(std::io::BufReader::new(reader), &all);
        let ids: Vec<&str> = c.iter().map(|e| e.id.as_str()).collect();
        eprintln!("{} entries: {ids:?}", c.len());
        assert!(ids.contains(&"firefox"));
    }

    #[test]
    fn an_index_archive_yields_its_package_names() {
        // Two gzip streams back to back, as Alpine signs them: signature, then the index.
        fn tar_gz(name: &str, body: &[u8]) -> Vec<u8> {
            let mut h = [0u8; 512];
            h[..name.len()].copy_from_slice(name.as_bytes());
            let size = format!("{:011o}\0", body.len());
            h[124..136].copy_from_slice(size.as_bytes());
            let mut tar = h.to_vec();
            tar.extend_from_slice(body);
            tar.resize(512 + body.len().div_ceil(512) * 512 + 1024, 0);
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            std::io::Write::write_all(&mut gz, &tar).unwrap();
            gz.finish().unwrap()
        }
        let mut both = tar_gz(".SIGN.RSA.alpine.rsa.pub", b"signature");
        both.extend(tar_gz("APKINDEX", b"C:Q1\nP:firefox\nV:1\n\nP:foot\nV:2\n"));
        let index = read_index_archive(&both[..]).unwrap();
        let p = index_packages(&index);
        assert!(p.contains("firefox") && p.contains("foot") && p.len() == 2);
    }

    #[test]
    fn a_tool_is_found_by_its_commands_and_its_parts_are_left_out() {
        let index = "P:postgresql18-client\nV:18.1-r0\nT:PostgreSQL client\n\
            p:postgresql-client cmd:psql=18.1-r0 so:libx.so.1=1 cmd:pg_dump=18.1-r0\n\n\
            P:postgresql18-doc\nT:Pages\n\nP:--root\nT:x\n\nP:libpq-dev\nT:Two\u{7} parts\n";
        let got = tools(&[index.to_string(), index.to_string()]);
        let names: Vec<&str> = got.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["libpq-dev", "postgresql18-client"]);
        assert_eq!(got[1].commands, ["postgresql-client", "psql", "pg_dump"]);
        assert_eq!(got[1].summary, "PostgreSQL client");
        assert!(got.iter().all(ToolEntry::ok));
    }
}
