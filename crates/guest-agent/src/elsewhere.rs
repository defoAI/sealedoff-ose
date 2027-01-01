// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Holds the rules for opening files and links "In a throwaway", and for choosing the app that
//! opens one.
//!
//! "In a throwaway" is an entry in the apps' *Open with* lists. It hands the file or link to the
//! Mac, which opens it in another Space that is thrown away afterwards. The host decides
//! everything; this side only asks, and serves what was asked for. These are plain functions, so
//! they are tested on any computer.
//!
//! How it works:
//! - [`desktop_entry`] and [`set_link_rule`] write what the apps in the Space read.
//! - [`target`] reads what an app asked to have opened.
//! - [`handler_for_type`], [`handler_for_link`] and [`exec_with`] find the app for a file or link
//!   that was given to this Space, and its command.
//!
//! Where it fits:
//! - `opener.rs` uses the first two parts, and talks to the Mac. `launch.rs` uses the last one.

use crate::apps::{exec_tokens, parse_desktop, THROWAWAY_ID};
use sealedoff_protocol::url_ok;
use std::path::PathBuf;

pub use sealedoff_protocol::guest::AGENT;
/// Where Docker keeps images, containers and volumes, below the home.
pub const DOCKER_DATA: &str = ".local/share/docker";
/// Where PostgreSQL's data is, below the home: a folder for each major version.
pub const POSTGRES_DATA: &str = ".local/share/sealedoff-postgres";

/// The directory where the agent listens for the opener. The directory has mode 0711; the socket in
/// it has mode 0600 and belongs to the user, because the Space's apps connect to it.
pub const OPEN_DIR: &str = "/run/sealedoff";
/// The socket on which the agent listens for the opener.
pub const OPEN_SOCKET: &str = "/run/sealedoff/open.sock";
/// Where files given to a Space are saved: the Downloads folder of its home.
pub const DOWNLOADS: &str = "/home/user/Downloads";
/// The system's list of default handlers. It is on the root disk, which is thrown away at every
/// start.
pub const MIMEAPPS: &str = "/etc/xdg/mimeapps.list";
/// The value of `BROWSER` while links go to a throwaway.
pub const BROWSER: &str = "/sbin/sealedoff-agent open";
/// How long the opener waits for the host's answer. The user may take a while to choose.
pub const OPEN_WAIT_SECS: u64 = 120;

/// The section of `mimeapps.list` that names the default handlers.
const DEFAULTS: &str = "[Default Applications]";
/// The types that stand for web links.
const LINK_TYPES: [&str; 2] = ["x-scheme-handler/http", "x-scheme-handler/https"];

/// File types by extension. Any other file is sent as `application/octet-stream`.
const TYPES: &[(&str, &str)] = &[
    ("pdf", "application/pdf"),
    ("txt", "text/plain"),
    ("html", "text/html"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("svg", "image/svg+xml"),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
    ("odp", "application/vnd.oasis.opendocument.presentation"),
    ("doc", "application/msword"),
    (
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    ("xls", "application/vnd.ms-excel"),
    (
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    ("ppt", "application/vnd.ms-powerpoint"),
    (
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ),
    ("zip", "application/zip"),
    ("csv", "text/csv"),
    ("md", "text/markdown"),
    ("epub", "application/epub+zip"),
];
/// The type of a file whose extension is not in [`TYPES`].
const OTHER: &str = "application/octet-stream";

/// Returns the type of a file, from the extension of its name in upper or lower case.
pub fn mime_for(name: &str) -> &'static str {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return OTHER;
    };
    let ext = ext.to_ascii_lowercase();
    TYPES
        .iter()
        .find(|(e, _)| *e == ext)
        .map_or(OTHER, |(_, m)| m)
}

/// Returns the desktop entry of "In a throwaway", for every type above and for web links.
pub fn desktop_entry() -> String {
    let mut types: Vec<&str> = TYPES.iter().map(|(_, m)| *m).collect();
    types.dedup();
    types.push(OTHER);
    types.extend(LINK_TYPES);
    format!(
        "[Desktop Entry]\nType=Application\nName=In a throwaway\nExec={AGENT} open %u\nTerminal=false\nMimeType={};\n",
        types.join(";")
    )
}

/// What the opener asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    File(PathBuf),
    Link(String),
}

/// Reads the opener's argument: an absolute path, a `file://` URI (what `%u` gives for a local
/// file), or an `http` or `https` link. Anything else is refused.
pub fn target(arg: &str) -> Option<Target> {
    if let Some(rest) = arg.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        let path = percent_decode(rest)?;
        return path.starts_with('/').then(|| Target::File(path.into()));
    }
    if url_ok(arg) {
        return Some(Target::Link(arg.to_string()));
    }
    (arg.starts_with('/') && !arg.contains('\0')).then(|| Target::File(arg.into()))
}

/// Decodes the `%41` escapes of a URI's path. `None` when an escape is malformed, or the result is
/// not UTF-8 or holds a NUL.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().filter(|p| !p.contains('\0'))
}

/// Returns the text of `mimeapps.list` with "In a throwaway" as the default for web links (`on`),
/// or without it. Other handlers on those lines are kept, and every other line is left as it was.
pub fn set_link_rule(text: &str, on: bool) -> String {
    let ours = format!("{THROWAWAY_ID}.desktop");
    let mut out: Vec<String> = Vec::new();
    let mut section = "";
    let mut defaults_end = None;
    let mut seen = [false; 2];
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if section == DEFAULTS {
                defaults_end = Some(out.len());
            }
            section = t;
            out.push(line.to_string());
            continue;
        }
        if section == DEFAULTS {
            if let Some((k, v)) = t.split_once('=') {
                if let Some(i) = LINK_TYPES.iter().position(|x| *x == k.trim()) {
                    seen[i] = true;
                    let mut ids: Vec<&str> = v
                        .split(';')
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != ours)
                        .collect();
                    if on {
                        ids.insert(0, &ours);
                    }
                    if !ids.is_empty() {
                        out.push(format!("{}={};", LINK_TYPES[i], ids.join(";")));
                    }
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    if section == DEFAULTS {
        defaults_end = Some(out.len());
    }
    if on {
        let missing: Vec<String> = LINK_TYPES
            .iter()
            .zip(seen)
            .filter(|(_, s)| !s)
            .map(|(k, _)| format!("{k}={ours};"))
            .collect();
        match defaults_end {
            Some(mut at) => {
                // Insert the lines before the blank lines that end the section.
                while at > 0 && out[at - 1].trim().is_empty() {
                    at -= 1;
                }
                for (i, l) in missing.into_iter().enumerate() {
                    out.insert(at + i, l);
                }
            }
            None => {
                if out.last().is_some_and(|l| !l.trim().is_empty()) {
                    out.push(String::new());
                }
                out.push(DEFAULTS.to_string());
                out.extend(missing);
            }
        }
    }
    if out.is_empty() {
        return String::new();
    }
    out.join("\n") + "\n"
}

/// Returns the argv of an `Exec` line, with the file or link in place of its first `%f`, `%F`, `%u`
/// or `%U`. Other field codes are dropped, and `%%` becomes `%`.
pub fn exec_with(exec: &str, target: &str) -> Vec<String> {
    let mut placed = false;
    let mut argv = Vec::new();
    for a in exec_tokens(exec) {
        match a.as_str() {
            "%f" | "%F" | "%u" | "%U" => {
                if !placed {
                    argv.push(target.to_string());
                    placed = true;
                }
            }
            "%%" => argv.push("%".into()),
            _ if a.len() == 2 && a.starts_with('%') => {}
            _ => {
                let a = a.replace("%%", "%");
                if !a.is_empty() {
                    argv.push(a);
                }
            }
        }
    }
    argv
}

/// Returns the `.desktop` entries in `dir` as (id, text), sorted by id, so that "the first" is
/// always the same one.
pub fn read_entries(dir: &str) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().to_string_lossy().into_owned();
            let id = file.strip_suffix(".desktop")?.to_string();
            let text = std::fs::read_to_string(e.path()).ok()?;
            Some((id, text))
        })
        .collect();
    entries.sort();
    entries
}

/// Returns the id and `Exec` of the first app that opens the type `mime`. "In a throwaway" is never
/// returned.
pub fn handler_for_type(entries: &[(String, String)], mime: &str) -> Option<(String, String)> {
    find(entries, |d| {
        d.mime_types.iter().any(|m| m.eq_ignore_ascii_case(mime))
    })
}

/// Returns the id and `Exec` of the app for a web link: the first that handles `https`, else the
/// first web browser. "In a throwaway" is never returned.
pub fn handler_for_link(entries: &[(String, String)]) -> Option<(String, String)> {
    handler_for_type(entries, "x-scheme-handler/https")
        .or_else(|| find(entries, |d| d.categories.iter().any(|c| c == "WebBrowser")))
}

/// Returns the id and `Exec` of the first entry that can be run and that `wanted` accepts, "In a
/// throwaway" left out.
fn find(
    entries: &[(String, String)],
    wanted: impl Fn(&crate::apps::DesktopEntry) -> bool,
) -> Option<(String, String)> {
    entries
        .iter()
        .filter(|(id, _)| id != THROWAWAY_ID)
        .filter_map(|(id, text)| Some((id, parse_desktop(text)?)))
        .find(|(_, d)| d.runnable && wanted(d))
        .map(|(id, d)| (id.clone(), d.exec))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_s_type_comes_from_its_extension() {
        assert_eq!(mime_for("invoice.pdf"), "application/pdf");
        assert_eq!(mime_for("Photo.JPG"), "image/jpeg");
        assert_eq!(mime_for("a.tar.zip"), "application/zip");
        assert_eq!(
            mime_for("report.docx"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        );
        assert_eq!(mime_for("README"), "application/octet-stream");
        assert_eq!(mime_for("setup.exe"), "application/octet-stream");
        // Every type in the table passes the protocol's check.
        use sealedoff_protocol::{Elsewhere, GuestMsg, Validate};
        for m in TYPES.iter().map(|(_, m)| *m).chain([OTHER]) {
            let msg = GuestMsg::OpenElsewhere {
                request: 1,
                what: Elsewhere::File {
                    name: "a".into(),
                    mime: m.into(),
                    bytes: 1,
                },
            };
            assert!(msg.validate().is_ok(), "{m}");
        }
    }

    #[test]
    fn the_desktop_entry_opens_every_type_and_web_links() {
        let text = desktop_entry();
        let d = parse_desktop(&text).unwrap();
        assert_eq!(d.name, "In a throwaway");
        assert_eq!(d.exec, "/sbin/sealedoff-agent open %u");
        assert!(d.shown && d.runnable);
        for (_, m) in TYPES {
            assert!(d.mime_types.iter().any(|x| x == m), "{m}");
        }
        for m in [OTHER, "x-scheme-handler/http", "x-scheme-handler/https"] {
            assert!(d.mime_types.iter().any(|x| x == m), "{m}");
        }
        assert!(text.contains("MimeType=") && text.ends_with(";\n"));
        assert_eq!(
            exec_with(&d.exec, "/home/user/a b.pdf"),
            [AGENT, "open", "/home/user/a b.pdf"]
        );
    }

    #[test]
    fn the_opener_takes_paths_file_uris_and_web_links_only() {
        assert_eq!(
            target("/home/user/Documents/invoice.pdf"),
            Some(Target::File("/home/user/Documents/invoice.pdf".into()))
        );
        assert_eq!(
            target("file:///home/user/My%20Files/a%C3%A9.pdf"),
            Some(Target::File("/home/user/My Files/aé.pdf".into()))
        );
        assert_eq!(
            target("file://localhost/etc/hosts"),
            Some(Target::File("/etc/hosts".into()))
        );
        assert_eq!(
            target("https://example.com/"),
            Some(Target::Link("https://example.com/".into()))
        );
        for bad in [
            "",
            "relative/path.pdf",
            "javascript:alert(1)",
            "ftp://example.com/",
            "file://host/etc/hosts",
            "file:///bad%2",
            "file:///nul%00",
            "https://",
            "https://a b",
        ] {
            assert_eq!(target(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_link_rule_sets_and_undoes_the_web_link_defaults() {
        // The file does not exist yet.
        let on = set_link_rule("", true);
        assert_eq!(
            on,
            "[Default Applications]\nx-scheme-handler/http=sealedoff-throwaway.desktop;\nx-scheme-handler/https=sealedoff-throwaway.desktop;\n"
        );
        assert_eq!(
            set_link_rule(&on, true),
            on,
            "setting it twice changes nothing"
        );
        assert_eq!(set_link_rule(&on, false), "[Default Applications]\n");

        // A file that has defaults already: ours goes first, the others stay, and other lines are
        // untouched.
        let theirs = "[Added Associations]\ntext/plain=foo.desktop;\n\n[Default Applications]\nx-scheme-handler/https=firefox.desktop;\ntext/html=firefox.desktop;\n\n[Removed Associations]\nimage/png=gimp.desktop;\n";
        let on = set_link_rule(theirs, true);
        assert_eq!(
            on,
            "[Added Associations]\ntext/plain=foo.desktop;\n\n[Default Applications]\nx-scheme-handler/https=sealedoff-throwaway.desktop;firefox.desktop;\ntext/html=firefox.desktop;\nx-scheme-handler/http=sealedoff-throwaway.desktop;\n\n[Removed Associations]\nimage/png=gimp.desktop;\n"
        );
        let off = set_link_rule(&on, false);
        assert_eq!(
            off,
            "[Added Associations]\ntext/plain=foo.desktop;\n\n[Default Applications]\nx-scheme-handler/https=firefox.desktop;\ntext/html=firefox.desktop;\n\n[Removed Associations]\nimage/png=gimp.desktop;\n"
        );
        assert_eq!(off, theirs);

        // A file without the section gets one at its end.
        let on = set_link_rule("[Added Associations]\na/b=c.desktop;\n", true);
        assert!(on.starts_with("[Added Associations]\na/b=c.desktop;\n\n[Default Applications]\n"));
        assert_eq!(
            set_link_rule("[Added Associations]\na/b=c.desktop;\n", false),
            "[Added Associations]\na/b=c.desktop;\n"
        );
    }

    #[test]
    fn exec_field_codes_take_the_file_or_link() {
        assert_eq!(
            exec_with("evince %U", "/home/user/Downloads/a.pdf"),
            ["evince", "/home/user/Downloads/a.pdf"]
        );
        assert_eq!(
            exec_with(r#""/opt/My App/run" --name %c -i %i %f %u 100%%"#, "/x"),
            ["/opt/My App/run", "--name", "-i", "/x", "100%"]
        );
        assert_eq!(
            exec_with("firefox --new-window %u", "https://example.com/"),
            ["firefox", "--new-window", "https://example.com/"]
        );
        // An `Exec` without a field code belongs to an app that takes no files, so it is given
        // none.
        assert_eq!(exec_with("gnome-calculator", "/x"), ["gnome-calculator"]);
    }

    fn entries() -> Vec<(String, String)> {
        let e = |id: &str, body: &str| {
            (
                id.to_string(),
                format!("[Desktop Entry]\nType=Application\nName={id}\n{body}"),
            )
        };
        let mut v = vec![
            e("sealedoff-throwaway", "Exec=/sbin/sealedoff-agent open %u\nMimeType=application/pdf;x-scheme-handler/https;\n"),
            e("vim", "Exec=vim %F\nTerminal=true\nMimeType=text/plain;\n"),
            e("old-viewer", "Exec=old %f\nHidden=true\nMimeType=application/pdf;\n"),
            e("org.gnome.Evince", "Exec=evince %U\nNoDisplay=true\nMimeType=application/pdf;image/png;\n"),
            e("mousepad", "Exec=mousepad %F\nMimeType=text/plain;\n"),
            e("zathura", "Exec=zathura %f\nMimeType=application/PDF;\n"),
            e("firefox", "Exec=firefox %u\nCategories=Network;WebBrowser;\nMimeType=text/html;\n"),
        ];
        v.sort();
        v
    }

    #[test]
    fn the_first_app_for_a_type_opens_it_never_ours() {
        let e = entries();
        assert_eq!(
            handler_for_type(&e, "application/pdf"),
            Some(("org.gnome.Evince".into(), "evince %U".into()))
        );
        assert_eq!(
            handler_for_type(&e, "text/plain"),
            Some(("mousepad".into(), "mousepad %F".into())),
            "never a terminal app"
        );
        assert_eq!(handler_for_type(&e, "application/zip"), None);
        // A link opens in a browser, found by its category when no app names `https`.
        assert_eq!(
            handler_for_link(&e),
            Some(("firefox".into(), "firefox %u".into()))
        );
        let mut with_handler = e.clone();
        with_handler.push((
            "chromium".into(),
            "[Desktop Entry]\nType=Application\nName=c\nExec=chromium %U\nMimeType=x-scheme-handler/https;\n".into(),
        ));
        with_handler.sort();
        assert_eq!(handler_for_link(&with_handler).unwrap().0, "chromium");
        let only_ours: Vec<_> = e
            .into_iter()
            .filter(|(id, _)| id == "sealedoff-throwaway")
            .collect();
        assert_eq!(handler_for_link(&only_ours), None);
        assert_eq!(handler_for_type(&only_ours, "application/pdf"), None);
    }

    #[test]
    fn entries_are_read_by_id() {
        let dir = std::env::temp_dir().join(format!("so-elsewhere-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.desktop"), "B").unwrap();
        std::fs::write(dir.join("a.desktop"), "A").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let got = read_entries(&dir.to_string_lossy());
        assert_eq!(
            got,
            [("a".to_string(), "A".to_string()), ("b".into(), "B".into())]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
