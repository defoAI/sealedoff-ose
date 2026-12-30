// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sends a builder VM's downloads through a cache on the developer's Mac, for development and tests
//! only.
//!
//! The cache holds Alpine's packages and catalog, and Mozilla's translations. A shipped image is
//! built without the feature `checks`, and there nothing in this file changes an address. With the
//! feature, an address is changed only while the host's broker answers the name [`NAME`], which it
//! does in a development run alone.
//!
//! What is checked stays the same either way: apk checks each package against the signed index, and
//! the index against Alpine's keys in the signed base. Only the hosts in [`HOSTS`] go through the
//! cache, so a kit's own repository is always fetched directly.
//!
//! Where it fits:
//! - `packages.rs` asks for [`repositories_file`]. `catalog.rs` and `language.rs` pass their
//!   addresses through [`through`].
//! - The cache itself is `scripts/dev-mirror.py`, and the engine leads the name to it in
//!   `crates/engine/src/templates/reach.rs`.

use std::fs;
use std::net::ToSocketAddrs;
use std::sync::OnceLock;

pub use sealedoff_protocol::DEV_MIRROR_NAME as NAME;

/// The hosts the cache stands in for.
const HOSTS: &[&str] = &[
    "dl-cdn.alpinelinux.org",
    "appstream.alpinelinux.org",
    // Firefox's and Thunderbird's translations. Those programs check Mozilla's signature on them.
    "releases.mozilla.org",
    "archive.mozilla.org",
];
/// The list of repositories that apk reads while the cache is on. `/run` is in memory, so the file
/// never becomes part of a template.
const FILE: &str = "/run/sealedoff-mirror-repositories";

/// Returns whether the host offers a cache. It is asked once, and only in a builder VM, never in a
/// Space.
pub fn on() -> bool {
    if !cfg!(feature = "checks") {
        return false;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !crate::user::has_home()
            && (NAME, 80)
                .to_socket_addrs()
                .is_ok_and(|mut a| a.next().is_some())
    })
}

/// Returns `url` as it is at the cache, when there is one and it stands in for that host. Otherwise
/// `url` is unchanged.
pub fn through(url: &str) -> String {
    match on() {
        true => cached(url),
        false => url.to_string(),
    }
}

/// Returns `url` as it is at the cache when it names one of [`HOSTS`] over https. Otherwise `url`
/// is unchanged.
fn cached(url: &str) -> String {
    let Some(rest) = url.strip_prefix("https://") else {
        return url.to_string();
    };
    let host = rest.split('/').next().unwrap_or_default();
    if HOSTS.contains(&host) {
        format!("http://{NAME}/{rest}")
    } else {
        url.to_string()
    }
}

/// Returns one line of a repositories file with its address at the cache. A `@tag` in front is
/// kept; a comment becomes an empty line.
fn line_through(line: &str) -> String {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return String::new();
    }
    match line.split_once(char::is_whitespace) {
        Some((tag, url)) if tag.starts_with('@') => format!("{tag} {}", cached(url.trim())),
        _ => cached(line),
    }
}

/// Returns the list of all repositories the image names, from its main file and then
/// `repositories.d`, with their addresses at the cache.
fn rewritten(main: &str, extra: &[String]) -> String {
    let mut out = String::new();
    for text in std::iter::once(main).chain(extra.iter().map(String::as_str)) {
        for line in text.lines().map(line_through).filter(|l| !l.is_empty()) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// Writes the repositories file that apk must read while the cache is on, and returns its path.
/// Returns `None` when the cache is off.
///
/// The file is written each time, because a kit may have added a repository since the last one.
pub fn repositories_file() -> Option<&'static str> {
    if !on() {
        return None;
    }
    let main = fs::read_to_string("/etc/apk/repositories").unwrap_or_default();
    let mut lists: Vec<_> = fs::read_dir("/etc/apk/repositories.d")
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    lists.retain(|p| p.extension().is_some_and(|e| e == "list"));
    lists.sort();
    let extra: Vec<String> = lists
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .collect();
    fs::write(FILE, rewritten(&main, &extra)).ok()?;
    Some(FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(feature = "checks"))]
    fn an_image_without_the_checks_knows_no_cache() {
        let url = "https://releases.mozilla.org/pub/firefox/x.xpi";
        assert!(!on());
        assert_eq!(through(url), url);
        assert_eq!(repositories_file(), None);
    }

    #[test]
    fn only_alpines_hosts_go_through_the_cache() {
        assert_eq!(
            cached("https://dl-cdn.alpinelinux.org/alpine/v3.24/main"),
            "http://mirror.sealedoff.test/dl-cdn.alpinelinux.org/alpine/v3.24/main"
        );
        assert_eq!(
            cached("https://appstream.alpinelinux.org/data/v3.24/main/icons-64x64.tar.gz"),
            "http://mirror.sealedoff.test/appstream.alpinelinux.org/data/v3.24/main/icons-64x64.tar.gz"
        );
        // A kit's own repository, a look-alike host and plain http are left alone.
        for url in [
            "https://downloads.claude.ai/claude-code/apk/stable",
            "https://dl-cdn.alpinelinux.org.example/alpine",
            "http://dl-cdn.alpinelinux.org/alpine/v3.24/main",
        ] {
            assert_eq!(cached(url), url);
        }
    }

    #[test]
    fn a_repositories_file_keeps_its_tags_and_its_other_repositories() {
        let main = "# Alpine\nhttps://dl-cdn.alpinelinux.org/alpine/v3.24/main\n\nhttps://dl-cdn.alpinelinux.org/alpine/v3.24/community\n";
        let kit = "@claude https://downloads.claude.ai/claude-code/apk/stable\n".to_string();
        assert_eq!(
            rewritten(main, &[kit]),
            "http://mirror.sealedoff.test/dl-cdn.alpinelinux.org/alpine/v3.24/main\n\
             http://mirror.sealedoff.test/dl-cdn.alpinelinux.org/alpine/v3.24/community\n\
             @claude https://downloads.claude.ai/claude-code/apk/stable\n"
        );
    }
}
