// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for a Space's internet: how it goes online, which websites it may reach, its open
//! connections, and the logs that can be saved of them.
//!
//! Every change is made by the engine and holds for a running Space at once. Nothing here opens a
//! connection itself.
//!
//! Where it fits:
//! - Called by the page. `../advanced.rs` uses [`csv`] and [`downloads_file`] for its own files.
//! - The rules are in `crates/engine` (`rules.rs`, `net.rs`, `appliances/`, `vpnfile.rs`), the
//!   network stack in `crates/netbroker`.

use super::engine;
use super::errors::{explain, keyed, Refused, Res};
use super::lifecycle::busy;
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_engine::EngineError;

/// Returns the network of every running Space now: its connections (from its own network stack or
/// its first appliance), Tor's paths, what it was refused, what it blocks, and any packet record.
///
/// This never waits for an appliance: each one's last answer is kept and returned.
#[command]
pub(super) async fn network(app: Shared<'_>) -> Res<Vec<sealedoff_engine::netview::SpaceNet>> {
    engine(app, |m| {
        let ids: Vec<String> = m
            .spaces()
            .filter(|r| m.is_running(&r.id))
            .map(|r| r.id.clone())
            .collect();
        ids.iter().map(|id| m.connections(id)).collect()
    })
    .await
}

/// Closes one connection of a Space. Its app may open it again.
#[command]
pub(super) async fn close_connection(app: Shared<'_>, id: String, connection: u64) -> Res<()> {
    engine(app, move |m| m.close_connection(&id, connection)).await
}

/// Blocks website `name` in Space `id`, from now on and at once. This is *Block (site) in (Space)*,
/// and it is noted in Activity.
#[command]
pub(super) async fn block_site(app: Shared<'_>, id: String, name: String) -> Res<()> {
    engine(app, move |m| m.block_site(&id, &name)).await
}

/// Lets a website through a Space's Pi-hole although a block list names it, or takes that back.
#[command]
pub(super) async fn allow_site(app: Shared<'_>, id: String, name: String, on: bool) -> Res<()> {
    engine(app, move |m| m.allow_site(&id, &name, on)).await
}

/// Lets everything through a Space's Pi-hole for `secs` seconds. After that it blocks again by
/// itself; 0 ends the pause now.
#[command]
pub(super) async fn pause_pihole(app: Shared<'_>, id: String, secs: u32) -> Res<()> {
    engine(app, move |m| m.pause_pihole(&id, secs)).await
}

/// Lets a Space reach a blocked site again, from the Space's Protection page.
#[command]
pub(super) async fn unblock_site(app: Shared<'_>, id: String, name: String) -> Res<()> {
    engine(app, move |m| m.unblock_site(&id, &name)).await
}

/// Gives new Tor connections a new path, with Advanced on.
#[command]
pub(super) async fn new_tor_path(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| m.new_tor_path(&id)).await
}

/// Returns a path in the Mac's Downloads named after `name` and the current time, which no existing
/// file has.
pub(crate) fn downloads_file(name: &str, ext: &str) -> std::path::PathBuf {
    let dir = sealedoff_desktop_macos::sends::mac_downloads();
    let _ = std::fs::create_dir_all(&dir);
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let stamp = stamp();
    (1..)
        .map(|n| {
            dir.join(if n == 1 {
                format!("{clean}-{stamp}.{ext}")
            } else {
                format!("{clean}-{stamp}-{n}.{ext}")
            })
        })
        .find(|p| !p.exists())
        .expect("a free name")
}

/// Returns the current time for a file's name: `2026-11-08-140259`.
fn stamp() -> String {
    let Some(t) = crate::util::local(crate::util::unix_now()) else {
        return "now".into();
    };
    format!(
        "{:04}-{:02}-{:02}-{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// Returns `field` as one CSV field, quoted if it holds a comma, a quote or a line break.
pub(crate) fn csv(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// Saves the Space's connections of this moment as CSV in Downloads, and returns the file's name.
/// This is *Save connection log*. The log says who was connected, not what was sent.
#[command]
pub(super) async fn save_connection_log(app: Shared<'_>, id: String) -> Res<String> {
    let i = id.clone();
    let (name, net) = engine(app, move |m| {
        let r = m
            .space(&i)
            .ok_or_else(|| EngineError::NoSuchSpace(i.clone()))?;
        // A throwaway leaves no record, so this is refused before anything is written.
        if r.throwaway {
            return Err(EngineError::NeverRecorded);
        }
        Ok((r.name.clone(), m.connections(&i)?))
    })
    .await?;
    // The file is written without holding the engine, because macOS may first ask the user for
    // access to Downloads.
    let path = crate::shell::spawn_blocking(move || {
        let path = downloads_file(&name, "csv");
        std::fs::write(&path, connection_log(&name, &net)).map(|()| path)
    })
    .await
    .map_err(Refused::other)?
    .map_err(|e| explain(Box::new(EngineError::from(e))))?;
    engine(app, move |m| m.note_network_log(&id)).await?;
    Ok(file_name(&path))
}

/// Returns the last part of `path`, for the page.
pub(super) fn file_name(path: &std::path::Path) -> String {
    let file = path.file_name().unwrap_or_default();
    file.to_string_lossy().into_owned()
}

/// Returns a Space's connections as CSV: those that are open, and the names it was refused.
///
/// The columns and the words in them (`udp`, `open`) are the same in every language, because such a
/// log is usually read by a program.
fn connection_log(name: &str, net: &sealedoff_engine::netview::SpaceNet) -> String {
    let way = csv(net.via.unwrap_or("normal"));
    let mut out = String::from("space,way_out,site,address,port,reached,kind,sent_bytes,received_bytes,open_seconds,tor_path,state\n");
    let mut row = |fields: [String; 12]| {
        out += &fields.join(",");
        out.push('\n');
    };
    for c in &net.connections {
        let tor_path = c
            .circuit
            .and_then(|x| net.circuits.iter().find(|y| y.id == x))
            .map(|y| {
                y.relays
                    .iter()
                    .map(|r| {
                        let ip = r.ip.as_deref().unwrap_or("");
                        format!("{} {} {ip}", r.nickname, r.country)
                    })
                    .collect::<Vec<_>>()
                    .join(" > ")
            })
            .unwrap_or_default();
        row([
            csv(name),
            way.clone(),
            csv(c.name.as_deref().unwrap_or("")),
            csv(&c.addr),
            c.port.to_string(),
            csv(c.remote.as_deref().unwrap_or("")),
            (if c.udp { "udp" } else { "tcp" }).to_string(),
            c.up.to_string(),
            c.down.to_string(),
            c.secs.to_string(),
            csv(&tor_path),
            (if c.connecting { "connecting" } else { "open" }).to_string(),
        ]);
    }
    for site in &net.refused {
        let mut fields: [String; 12] = Default::default();
        fields[0] = csv(name);
        fields[1] = way.clone();
        fields[2] = csv(site);
        fields[7] = "0".into();
        fields[8] = "0".into();
        fields[11] = "refused".into();
        row(fields);
    }
    out
}

/// Starts to record a Space's packets into a new `.pcap` file in Downloads, with Advanced on.
/// Returns the file's name.
#[command]
pub(super) async fn start_record(app: Shared<'_>, id: String) -> Res<String> {
    let i = id.clone();
    let name = engine(app, move |m| match m.space(&i) {
        Some(r) => Ok(r.name.clone()),
        None => Err(EngineError::NoSuchSpace(i)),
    })
    .await?;
    let path = crate::shell::spawn_blocking(move || downloads_file(&name, "pcap"))
        .await
        .map_err(Refused::other)?;
    let r = engine(app, move |m| m.start_record(&id, &path)).await?;
    Ok(file_name(&r.path))
}

/// Stops recording a Space's packets, and returns what the record holds.
#[command]
pub(super) async fn stop_record(
    app: Shared<'_>,
    id: String,
) -> Res<Option<sealedoff_engine::packets::RecordInfo>> {
    engine(app, move |m| m.stop_record(&id)).await
}

/// Returns the website's name in what was typed or pasted, which may be a whole address or just the
/// name.
///
/// An empty line gives an empty string. Anything else that is not a website's name is refused, so
/// that no line is dropped in silence.
fn site_name(typed: &str) -> Res<String> {
    let name = typed
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .trim_matches('.')
        .to_lowercase();
    let plain = name.len() <= 253
        && name.contains('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c));
    if plain || typed.trim().is_empty() {
        Ok(name)
    } else {
        Err(keyed("error.siteAddress", "", ""))
    }
}

/// Returns the names of all websites in what was typed. The question before a change and the change
/// itself both read them with this, so that they can't mean different websites.
pub(crate) fn site_names(typed: &[String]) -> Res<Vec<String>> {
    let most = sealedoff_protocol::MAX_RULE_NAMES;
    if typed.len() > most {
        return Err(explain(EngineError::TooManyWebsites(most).into()));
    }
    typed
        .iter()
        .map(|n| site_name(n))
        .filter(|n| n.as_deref() != Ok(""))
        .collect()
}

/// Sets the websites a Locked down Space may reach (NW-1, NW-3), applied at once.
#[command]
pub(super) async fn set_allowlist(app: Shared<'_>, id: String, names: Vec<String>) -> Res<()> {
    let names = site_names(&names)?;
    engine(app, move |m| m.set_allowlist(&id, names)).await
}

/// Sets how a Space reaches the internet: `normal`, `off`, or through appliances (`tor`, or with
/// Advanced a chain such as `relay,tor`).
///
/// A running Space changes at once. If an appliance's template was never built, it is built now and
/// the Space is offline until it is ready. Returns `now`, or `nextStart` if the change waits for
/// the next start.
#[command]
pub(super) async fn set_internet(app: Shared<'_>, id: String, how: String) -> Res<&'static str> {
    use sealedoff_engine::appliances::{ApplianceKind, Internet};
    let internet = match how.as_str() {
        "normal" => Internet::Normal,
        "off" => Internet::Off,
        list => Internet::Through(
            list.split(',')
                .map(|k| ApplianceKind::parse(k).ok_or_else(|| format!("no appliance {k}")))
                .collect::<Result<_, _>>()?,
        ),
    };
    let d = app.desktop.clone();
    let i = id.clone();
    let applied = engine(app, move |m| m.set_internet(&id, internet)).await?;
    super::create::prepare_appliances(&app, &i).await?;
    crate::shell::spawn_blocking(move || d.restyle(&i))
        .await
        .map_err(Refused::other)?;
    Ok(match applied {
        sealedoff_engine::Applied::Now => "now",
        sealedoff_engine::Applied::NetworkDeviceOnNextStart
        | sealedoff_engine::Applied::SoundOnNextStart
        | sealedoff_engine::Applied::DevicesOnNextStart => "nextStart",
    })
}

/// Sets a Space's VPN file, and returns the VPN's servers.
///
/// The file is checked and sealed under the Space's key, which takes Touch ID if the Space is
/// locked.
pub(crate) async fn set_vpn(
    app: Shared<'_>,
    id: String,
    setup: sealedoff_protocol::VpnSetup,
) -> Res<Vec<String>> {
    let i = id.clone();
    busy(app, &i, "busy.vpn", None, move |d| {
        d.engine
            .lock()
            .unwrap()
            .set_vpn(&id, setup)
            .map(|info| info.servers)
            .map_err(|e| explain(e.into()))
    })
    .await
}

/// Forgets a Space's VPN file. If the Space goes online through it, it has no internet until
/// another way is chosen.
#[command]
pub(super) async fn remove_vpn(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| m.remove_vpn(&id)).await
}

/// Checks a Space's appliances again. This is *Test again*.
#[command]
pub(super) async fn recheck_network(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| m.recheck_network(&id)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A website's name is taken out of whatever was pasted, and anything that holds none is
    /// refused.
    #[test]
    fn a_website_is_taken_as_it_is_typed_and_what_is_none_is_refused() {
        for (typed, name) in [
            ("example.org", "example.org"),
            (" https://Example.org/a?b#c ", "example.org"),
            ("http://example.org.", "example.org"),
            ("", ""),
            ("  ", ""),
        ] {
            assert_eq!(site_name(typed).as_deref(), Ok(name), "{typed:?}");
        }
        for typed in [
            "localhost",
            "https://",
            "münchen.example",
            "a b.example",
            ".",
        ] {
            let said = site_name(typed).unwrap_err();
            assert_eq!(said.key(), "error.siteAddress", "{typed:?}");
        }
        assert!(site_name(&format!("{}.example", "a".repeat(260))).is_err());
    }

    #[test]
    fn a_connection_log_has_its_twelve_columns_in_every_row() {
        use sealedoff_engine::netview::SpaceNet;
        let net = SpaceNet {
            id: "work".into(),
            none: false,
            via: None,
            connections: Vec::new(),
            circuits: Vec::new(),
            refused: vec!["ads.example".into()],
            blocked: Vec::new(),
            record: None,
        };
        let log = connection_log("Work", &net);
        let rows: Vec<&str> = log.lines().collect();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.split(',').count() == 12), "{log}");
        assert_eq!(rows[1], "Work,normal,ads.example,,,,,0,0,,,refused");
    }
}
