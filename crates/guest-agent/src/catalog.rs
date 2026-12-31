// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Fetches the list of apps that Alpine's repository offers, and sends it to the Mac with the icons
//! as plain pixels.
//!
//! The catalog and icon files are not signed, so an app is only listed when its package is in the
//! index that apk has checked. The files are read here, inside the builder VM, so that the Mac
//! never parses them.
//!
//! How it works:
//! 1. The catalogs and icon archives are downloaded, and meanwhile apk fetches and checks the
//!    package index.
//! 2. Each catalog is parsed and its entries are sent.
//! 3. The icons of those entries are decoded and sent.
//!
//! Where it fits:
//! - Called by `agent.rs` for `ListApps`, `FetchCatalog` and `FetchTools`, which the engine sends to a builder
//!   VM.
//! - `apps.rs` parses the catalog, `icons.rs` decodes the icons, and `mirror.rs` may put a
//!   developer's cache in front.

use crate::agent::{no_catalog, send, send_batches, with_heartbeat, Out};
use crate::children::Start;
use crate::packages::{apk, Reporter};
use crate::sys::PATH;
use sealedoff_protocol::{GuestMsg, Stage};
use std::fs::{self, File};
use std::process::Command;

/// Sends the apps this image holds, from its `.desktop` files and apk's database of which package
/// owns each file.
pub(crate) fn list_apps(out: &mut Out) -> bool {
    let db = fs::read_to_string("/lib/apk/db/installed").unwrap_or_default();
    let apps =
        crate::apps::installed_apps(crate::apps::APPLICATIONS, &crate::apps::file_owners(&db));
    send_batches(out, apps, |apps, last| GuestMsg::Apps { apps, last })
}

/// Returns this image's Alpine release (`v3.24`) and architecture, which are part of the catalog's
/// address.
fn release_arch() -> Result<(String, String), String> {
    let release = fs::read_to_string("/etc/alpine-release").map_err(|e| e.to_string())?;
    let mut parts = release.trim().split('.');
    let release = match (parts.next(), parts.next()) {
        (Some(a), Some(b)) if a.chars().chain(b.chars()).all(|c| c.is_ascii_digit()) => {
            format!("v{a}.{b}")
        }
        _ => return Err(format!("unexpected release {release:?}")),
    };
    let arch = fs::read_to_string("/etc/apk/arch").unwrap_or_else(|_| "aarch64".into());
    let arch = arch.trim().to_string();
    if !arch.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("unexpected architecture".into());
    }
    Ok((release, arch))
}

/// Returns the names of the packages in the index that apk downloaded and checked.
pub(crate) fn index_packages() -> Result<std::collections::HashSet<String>, String> {
    let mut packages = std::collections::HashSet::new();
    for index in indexes()? {
        packages.extend(crate::apps::index_packages(&index));
    }
    Ok(packages)
}

/// Returns the text of each repository's index that apk downloaded and checked. Fails when there is
/// none.
fn indexes() -> Result<Vec<String>, String> {
    let mut all = Vec::new();
    for e in fs::read_dir("/var/cache/apk")
        .map_err(|e| format!("package index: {e}"))?
        .flatten()
    {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("APKINDEX.") && name.ends_with(".tar.gz") {
            let index = File::open(e.path())
                .and_then(crate::apps::read_index_archive)
                .map_err(|err| format!("{name}: {err}"))?;
            all.push(index);
        }
    }
    if all.is_empty() {
        return Err("no package index after apk update".into());
    }
    Ok(all)
}

/// Sends the repository's packages that have no window, from the index that apk checked for the
/// catalog just before.
pub(crate) fn fetch_tools(out: &mut Out) -> bool {
    let tools = match indexes() {
        Ok(all) => crate::apps::tools(&all),
        Err(e) => return no_catalog(out, &e),
    };
    for entries in sealedoff_protocol::ToolEntry::batches(tools) {
        if !send(
            out,
            &GuestMsg::Tools {
                entries,
                last: false,
            },
        ) {
            return false;
        }
    }
    let (entries, last) = (Vec::new(), true);
    send(out, &GuestMsg::Tools { entries, last })
}

/// Downloads `url` to `path` on a thread of its own. The thread returns true when the file arrived.
pub(crate) fn download(url: String, path: String) -> std::thread::JoinHandle<bool> {
    std::thread::spawn(move || {
        Command::new("wget")
            .args(["-q", "-T", "60", "-O", &path, &url])
            .env("PATH", PATH)
            .run()
            .is_ok_and(|s| s.success())
    })
}

/// Alpine's repositories, the smaller one first.
const REPOS: [&str; 2] = ["main", "community"];

/// Sends the repository's desktop apps and their icons. To be fast, the package index, both
/// catalogs and both icon archives are fetched at the same time. Entries are sent as soon as they
/// can be checked against the signed index, those of the smaller repository first; icons follow as
/// they are decoded. A missing icon archive only means fewer icons.
pub(crate) fn fetch_catalog(out: &mut Out) -> bool {
    let t0 = std::time::Instant::now();
    let (release, arch) = match release_arch() {
        Ok(x) => x,
        Err(e) => return no_catalog(out, &e),
    };
    let base = crate::mirror::through(&format!("https://appstream.alpinelinux.org/data/{release}"));
    let catalogs: Vec<_> = REPOS
        .iter()
        .map(|r| {
            let path = format!("/tmp/appstream-{r}.xml.gz");
            (
                path.clone(),
                download(format!("{base}/{r}/Components-{arch}.xml.gz"), path),
            )
        })
        .collect();
    let archives: Vec<_> = REPOS
        .iter()
        .map(|r| {
            let path = format!("/tmp/icons-{r}.tar.gz");
            (
                path.clone(),
                download(format!("{base}/{r}/icons-64x64.tar.gz"), path),
            )
        })
        .collect();
    let mut report = Reporter::new(out);
    report.send(Stage::Index, 0, 1);
    let packages = with_heartbeat(out, || {
        apk(&["update", "--no-progress"]).map_err(|e| format!("package index: {e}"))?;
        index_packages()
    });
    report.send(Stage::Index, 1, 1);
    let packages = match packages {
        Ok(p) => p,
        Err(e) => return no_catalog(out, &e),
    };
    let t_index = t0.elapsed();
    // Send each repository's entries as soon as its catalog has arrived, and no id twice.
    let mut sent = std::collections::HashSet::new();
    let mut icon_files: Vec<Vec<(String, String)>> = Vec::new();
    for (repo, (path, got)) in REPOS.iter().zip(catalogs) {
        let ok = with_heartbeat(out, || got.join().unwrap_or(false));
        if !ok {
            let _ = fs::remove_file(&path);
            return no_catalog(out, &format!("could not download the {repo} catalog"));
        }
        let parsed = match File::open(&path) {
            Ok(f) => crate::apps::parse_catalog_with_icons(
                std::io::BufReader::new(flate2::read::MultiGzDecoder::new(f)),
                &packages,
            ),
            Err(e) => return no_catalog(out, &e.to_string()),
        };
        let _ = fs::remove_file(&path);
        let mut entries = Vec::new();
        let mut icons = Vec::new();
        for (e, icon) in parsed {
            if sent.insert(e.id.clone()) {
                if let Some(i) = icon {
                    icons.push((e.id.clone(), i));
                }
                entries.push(e);
            }
        }
        for batch in sealedoff_protocol::CatalogEntry::batches(entries) {
            if !send(
                out,
                &GuestMsg::Catalog {
                    entries: batch,
                    last: false,
                },
            ) {
                return false;
            }
        }
        icon_files.push(icons);
    }
    if !send(
        out,
        &GuestMsg::Catalog {
            entries: Vec::new(),
            last: true,
        },
    ) {
        return false;
    }
    let t_entries = t0.elapsed();
    // Decode the icons here and send them as plain pixels, a few in each message.
    let mut count = 0usize;
    let mut batch = Vec::new();
    for ((path, got), wanted) in archives.into_iter().zip(icon_files) {
        let ok = with_heartbeat(out, || got.join().unwrap_or(false));
        let names: std::collections::HashSet<String> =
            wanted.iter().map(|(_, f)| f.clone()).collect();
        let files = if ok && !names.is_empty() {
            File::open(&path)
                .and_then(|f| crate::icons::read_archive(f, &names))
                .unwrap_or_default()
        } else {
            Default::default()
        };
        let _ = fs::remove_file(&path);
        for (id, file) in wanted {
            let Some(rgba) = files.get(&file).and_then(|b| crate::icons::decode(b)) else {
                continue;
            };
            batch.push(sealedoff_protocol::AppIcon { id, rgba });
            count += 1;
            if batch.len() == sealedoff_protocol::MAX_ICONS
                && !send(
                    out,
                    &GuestMsg::Icons {
                        icons: std::mem::take(&mut batch),
                        last: false,
                    },
                )
            {
                return false;
            }
        }
    }
    let done = send(
        out,
        &GuestMsg::Icons {
            icons: batch,
            last: true,
        },
    );
    eprintln!(
        "sealedoff-agent: catalog: index {:.1} s, {} apps sent at {:.1} s, {count} icons at {:.1} s",
        t_index.as_secs_f64(),
        sent.len(),
        t_entries.as_secs_f64(),
        t0.elapsed().as_secs_f64()
    );
    done
}
