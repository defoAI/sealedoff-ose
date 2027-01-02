// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Says what each message may hold.
//!
//! How it works:
//! - [`Validate`] has one arm for each message, and none for "all the others": a new message does
//!   not compile until its limits are decided here.
//! - A message that fails is refused with a short name for what was wrong.
//!
//! Where it fits:
//! - [`crate::encode`] checks a message before it is sent, and [`crate::Decoder`] checks it again
//!   before the receiver sees it.
//! - The checks of single values are in the files beside this one, with the types they belong to.

use super::*;
use crate::keymap::key_table_ok;
use crate::languages::{language, locale_ok, zone_ok, LANGUAGES};

/// A message that knows its own limits.
pub trait Validate {
    /// Returns an error that names the part of the message that is over its limit or has the wrong
    /// form.
    fn validate(&self) -> Result<(), &'static str>;
}

/// The longest body of a `Notification`, in bytes.
const MAX_NOTIFICATION: usize = 1024;

/// The most memory that a Space may report, in MB: 1 TiB.
pub const MAX_MEMORY_MB: u32 = 1 << 20;

/// Turns the result of a check into that of [`Validate::validate`]. `what` names the thing that was
/// checked.
pub(super) fn check(ok: bool, what: &'static str) -> Result<(), &'static str> {
    if ok {
        Ok(())
    } else {
        Err(what)
    }
}

impl Validate for GuestMsg {
    fn validate(&self) -> Result<(), &'static str> {
        match self {
            GuestMsg::Hello { agent } => check(text(agent, 64), "agent name"),
            GuestMsg::WrittenOut => Ok(()),
            GuestMsg::WindowCreated {
                window,
                width,
                height,
                offset,
                title,
            } => {
                window_ok(*window)?;
                surface_ok(*width, *height, *offset)?;
                check(text(title, MAX_TITLE), "window title")
            }
            GuestMsg::WindowResized {
                window,
                width,
                height,
                offset,
            } => {
                window_ok(*window)?;
                surface_ok(*width, *height, *offset)
            }
            GuestMsg::WindowDamage {
                window,
                slot,
                rects,
            } => {
                window_ok(*window)?;
                check((1..=MAX_RECTS).contains(&rects.len()), "damage rectangles")?;
                let inside = |r: &Rect| {
                    r.w > 0
                        && r.h > 0
                        && r.x.saturating_add(r.w) <= MAX_SIDE
                        && r.y.saturating_add(r.h) <= MAX_SIDE
                };
                check(rects.iter().all(inside), "damage rectangle bounds")?;
                check(*slot <= 1, "slot")
            }
            GuestMsg::WindowClosed { window } => window_ok(*window),
            GuestMsg::TextField { window, field } => {
                window_ok(*window)?;
                match field {
                    TextField::Text {
                        cursor: Some(r), ..
                    } => check(
                        [r.x, r.y, r.w, r.h].iter().all(|v| *v <= MAX_SIDE),
                        "text cursor",
                    ),
                    TextField::Text { cursor: None, .. } | TextField::None | TextField::Keys => {
                        Ok(())
                    }
                }
            }
            GuestMsg::ClipboardOffer { mime_types, .. } => {
                check(mime_list(mime_types), "clipboard types")
            }
            GuestMsg::ClipboardData { data, .. } => {
                check(data.len() <= MAX_CLIPBOARD_CHUNK, "clipboard chunk")
            }
            GuestMsg::Notification { title, body } => check(
                text(title, MAX_TITLE) && text(body, MAX_NOTIFICATION),
                "notification text",
            ),
            GuestMsg::Apps { apps, .. } => check(
                apps.len() <= MAX_BATCH && apps.iter().all(InstalledApp::ok),
                "installed apps",
            ),
            GuestMsg::Updated { changes, .. } => check(
                changes.len() <= MAX_BATCH && changes.iter().all(PackageChange::ok),
                "updated packages",
            ),
            GuestMsg::Catalog { entries, .. } => check(
                entries.len() <= MAX_BATCH && entries.iter().all(CatalogEntry::ok),
                "catalog entries",
            ),
            GuestMsg::Icons { icons, .. } => check(
                icons.len() <= MAX_ICONS && icons.iter().all(AppIcon::ok),
                "icons",
            ),
            GuestMsg::Progress { done, total, .. } => {
                check(*total <= MAX_PROGRESS && done <= total, "progress")
            }
            GuestMsg::OpenElsewhere { what, .. } => match what {
                Elsewhere::File { name, mime, bytes } => check(
                    file_name_ok(name) && mime_ok(mime) && *bytes <= MAX_PUT_FILE,
                    "file to open elsewhere",
                ),
                Elsewhere::Link { url } => check(url_ok(url), "link to open elsewhere"),
            },
            GuestMsg::FileData { data, .. } => check(data.len() <= MAX_FILE_CHUNK, "file chunk"),
            GuestMsg::SendOffer { entries, .. } => check(
                entries.len() <= MAX_BATCH && entries.iter().all(SendEntry::ok),
                "send offer",
            ),
            GuestMsg::SendData { data, .. } => check(data.len() <= MAX_FILE_CHUNK, "send chunk"),
            GuestMsg::Received { names, .. } => check(
                names.len() <= MAX_BATCH && names.iter().all(|n| file_name_ok(n)),
                "received names",
            ),
            GuestMsg::HomeData { data, .. } => check(data.len() <= MAX_FILE_CHUNK, "home chunk"),
            GuestMsg::HomeUnpacked { code } | GuestMsg::HomePacked { code, .. } => {
                check(code.len() <= 8 && code.is_ascii(), "home code")
            }
            GuestMsg::ProjectEnded(end) => check(end.ok(), "project"),
            GuestMsg::Abilities { known } => check(
                known.len() <= MAX_ABILITIES && known.iter().all(|a| ability_ok(a)),
                "abilities",
            ),
            GuestMsg::Services { list } => check(services_ok(list), "services"),
            GuestMsg::Tools { entries, .. } => check(
                entries.len() <= MAX_BATCH && entries.iter().all(ToolEntry::ok),
                "tools",
            ),
            GuestMsg::ApplianceState(a) => check(
                a.progress <= 100 && one_line_or_empty(&a.detail, MAX_DETAIL),
                "appliance state",
            ),
            GuestMsg::ExitChecked { detail, .. } | GuestMsg::Probed { detail, .. } => {
                check(one_line_or_empty(detail, MAX_DETAIL), "detail")
            }
            GuestMsg::ApplianceFlows { flows, circuits } => check(
                flows.len() <= MAX_FLOWS_REPORTED
                    && circuits.len() <= MAX_CIRCUITS
                    && flows.iter().all(FlowInfo::ok)
                    && circuits.iter().all(Circuit::ok),
                "appliance flows",
            ),
            GuestMsg::ApplianceStopped {
                recent,
                paused_secs,
                ..
            } => check(
                recent.len() <= MAX_STOPPED_REPORTED
                    && *paused_secs <= MAX_FILTER_PAUSE
                    && recent.iter().all(|n| host_name_ok(n)),
                "stopped names",
            ),
            GuestMsg::Memory {
                total_mb,
                available_mb,
            } => check(
                *total_mb <= MAX_MEMORY_MB && available_mb <= total_mb,
                "memory",
            ),
            GuestMsg::MemoryClosed { name } => {
                let plain = |c: char| c.is_ascii_alphanumeric() || " ._-+".contains(c);
                check(
                    name.len() <= 32 && name.chars().all(plain),
                    "closed program",
                )
            }
            GuestMsg::Startup { from, output, .. } => check(
                output.len() <= MAX_FILE_CHUNK
                    && *from as usize + output.len() <= MAX_STARTUP_OUTPUT,
                "start-up output",
            ),
            // These hold only numbers and yes or no, and every value of them is allowed.
            GuestMsg::Pong { .. }
            | GuestMsg::SendFinished { .. }
            | GuestMsg::ServiceEmptied { .. }
            | GuestMsg::Room { .. }
            | GuestMsg::DeviceReady { .. }
            | GuestMsg::DeviceDone { .. }
            | GuestMsg::TakesText => Ok(()),
        }
    }
}

impl Validate for HostMsg {
    fn validate(&self) -> Result<(), &'static str> {
        match self {
            HostMsg::Resize { width, height, .. } => {
                check(side(*width) && side(*height), "window size")
            }
            HostMsg::Pointer { x, y, .. } => check(*x <= MAX_SIDE && *y <= MAX_SIDE, "pointer"),
            HostMsg::Scroll { dx, dy, .. } => check(
                [dx, dy].iter().all(|d| (-10_000..=10_000).contains(*d)),
                "scroll",
            ),
            HostMsg::Services { run } => check(
                run.len() <= Service::ALL.len()
                    && run.iter().enumerate().all(|(i, s)| !run[..i].contains(s)),
                "services",
            ),
            HostMsg::Scale { scale } => check((1..=3).contains(scale), "scale"),
            HostMsg::Pinch { scale, .. } => check((10..=100_000).contains(scale), "pinch scale"),
            HostMsg::ClipboardRequest { mime, .. } => check(mime_ok(mime), "clipboard type"),
            HostMsg::ClipboardSet {
                mime_types, data, ..
            } => check(
                mime_list(mime_types) && data.len() <= MAX_CLIPBOARD_CHUNK,
                "clipboard",
            ),
            HostMsg::Keymap { layout, variant } => check(
                keymap_name(layout, false) && keymap_name(variant, true),
                "keymap",
            ),
            HostMsg::Language { tag, locale, zone } => check(
                language(tag).is_some() && locale_ok(locale) && zone_ok(zone),
                "language",
            ),
            HostMsg::Translations { languages } => check(
                languages.len() <= LANGUAGES.len()
                    && languages.iter().all(|t| language(t).is_some()),
                "translations",
            ),
            HostMsg::KeyTable { keys } => check(key_table_ok(keys), "key table"),
            HostMsg::Preedit { text, from, to, .. } => check(
                composed_ok(text)
                    && from <= to
                    && text.is_char_boundary(*from as usize)
                    && text.is_char_boundary(*to as usize),
                "text being composed",
            ),
            HostMsg::Commit { text, replace, .. } => check(
                composed_ok(text) && !text.is_empty() && *replace <= MAX_REPLACED,
                "composed text",
            ),
            HostMsg::Launch { app_id } | HostMsg::Install { app_id } => {
                check(app_id_ok(app_id), "app id")
            }
            HostMsg::LaunchKit {
                app_id, project, ..
            } => {
                check(
                    app_id_ok(app_id) && app_id.starts_with("sealedoff-kit-"),
                    "kit entry",
                )?;
                check(project.as_deref().is_none_or(project_ok), "project")
            }
            HostMsg::PutFile { name, data, .. } => {
                check(file_name_ok(name) && data.len() <= MAX_FILE_CHUNK, "file")
            }
            HostMsg::OpenFile { name } => check(file_name_ok(name), "file name"),
            HostMsg::OpenLink { url } => check(url_ok(url), "link"),
            HostMsg::OpenFiles { path } => {
                check(path.is_empty() || send_path_ok(path), "files path")
            }
            HostMsg::ReceiveStart { from, .. } => check(file_name_ok(from), "receive folder"),
            HostMsg::ReceiveEntry { path, modified, .. } => {
                check(send_path_ok(path), "receive path")?;
                check(*modified <= MAX_FILE_TIME, "receive time")
            }
            HostMsg::ReceiveData { data, .. } => {
                check(data.len() <= MAX_FILE_CHUNK, "receive chunk")
            }
            HostMsg::HomeBytes { data, .. } => check(data.len() <= MAX_FILE_CHUNK, "home chunk"),
            HostMsg::ProjectStart {
                name,
                entries,
                bytes,
            } => check(
                file_name_ok(name)
                    && *entries <= MAX_PROJECT_ENTRIES
                    && *bytes <= MAX_PROJECT_BYTES,
                "project",
            ),
            HostMsg::ProjectBytes { data, .. } => {
                check(data.len() <= MAX_FILE_CHUNK, "project chunk")
            }
            HostMsg::ApplianceStart { rules, vpn, .. } => {
                check(rules.ok(), "network rules")?;
                check(vpn.as_ref().is_none_or(VpnSetup::ok), "vpn file")
            }
            HostMsg::ApplianceRules { rules } => check(rules.ok(), "network rules"),
            HostMsg::AppliancePause { secs } => check(*secs <= MAX_FILTER_PAUSE, "pause"),
            HostMsg::ApplianceBlock { names } | HostMsg::ApplianceAllow { names } => check(
                names.len() <= MAX_RULE_NAMES && names.iter().all(|n| host_name_ok(n)),
                "blocked names",
            ),
            HostMsg::ApplianceFirewalls { rules } => check(read_rules(rules).is_some(), "rules"),
            HostMsg::StartupFile {
                path, mode, data, ..
            } => check(
                startup_path_ok(path) && startup_mode_ok(*mode) && data.len() <= MAX_FILE_CHUNK,
                "start-up file",
            ),
            HostMsg::StartupRun { within } | HostMsg::StartupCheck { within } => {
                check((1..=MAX_STARTUP_WITHIN).contains(within), "start-up time")
            }
            HostMsg::StartupPacked { entries, bytes } => check(
                *entries <= MAX_STARTUP_FILES as u64 && *bytes <= MAX_STARTUP_BYTES,
                "start-up folder",
            ),
            HostMsg::StartupAsk { from, .. } => {
                check(*from as usize <= MAX_STARTUP_OUTPUT, "start-up place")
            }
            HostMsg::NetProbe { probe } => {
                let time = |secs: &u8| check((1..=60).contains(secs), "probe time");
                match probe {
                    Probe::Resolve { name } => check(host_name_ok(name), "probe name"),
                    Probe::Http { name, secs } => {
                        check(host_name_ok(name), "probe name")?;
                        time(secs)
                    }
                    Probe::Leaks { secs } => time(secs),
                }
            }
            HostMsg::SystemChange { add, remove } => check(
                (1..=MAX_PACKAGES).contains(&(add.len() + remove.len()))
                    && add.iter().all(|p| package_spec_ok(p))
                    && remove.iter().all(|p| package_ok(p)),
                "packages",
            ),
            HostMsg::KitFiles { write, remove } => check(
                write.len() + remove.len() <= MAX_KIT_FILES
                    && write.iter().all(KitFile::ok)
                    && remove.iter().all(|p| kit_path_ok(p)),
                "kit files",
            ),
            HostMsg::KitFetch { fetch, remove } => check(
                (1..=MAX_KIT_FETCHES).contains(&(fetch.len() + remove.len()))
                    && fetch.iter().all(KitFetch::ok)
                    && remove.iter().all(|n| kit_fetch_name_ok(n)),
                "kit downloads",
            ),
            // These hold only numbers and yes or no, of which every value is allowed, or nothing at
            // all.
            HostMsg::HelloAck { .. }
            | HostMsg::Key { .. }
            | HostMsg::Close { .. }
            | HostMsg::Focus { .. }
            | HostMsg::Ping { .. }
            | HostMsg::Shutdown
            | HostMsg::ListApps
            | HostMsg::FetchCatalog
            | HostMsg::SystemUpgrade
            | HostMsg::Watch
            | HostMsg::FileRequest { .. }
            | HostMsg::OpenAnswer { .. }
            | HostMsg::LinkRule { .. }
            | HostMsg::SendPull { .. }
            | HostMsg::SendCancel { .. }
            | HostMsg::SendFinish { .. }
            | HostMsg::ReceiveCommit { .. }
            | HostMsg::ReceiveAbort { .. }
            | HostMsg::Room
            | HostMsg::ApplianceStatus
            | HostMsg::ExitCheck
            | HostMsg::Hold { .. }
            | HostMsg::ApplianceFlows
            | HostMsg::ApplianceClose { .. }
            | HostMsg::ApplianceNewPath
            | HostMsg::ApplianceStopped
            | HostMsg::Device { .. }
            | HostMsg::DeviceLeaving
            | HostMsg::MemorySize { .. }
            | HostMsg::HomeUnpack { .. }
            | HostMsg::HomePack
            | HostMsg::HomePull
            | HostMsg::ProjectDone { .. }
            | HostMsg::Abilities
            | HostMsg::ServiceEmpty { .. }
            | HostMsg::FetchTools
            | HostMsg::WriteOut
            | HostMsg::Clock { .. } => Ok(()),
        }
    }
}
