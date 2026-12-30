// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs Pi-hole's resolver in an appliance, so that the names of ads and trackers do not resolve.
//!
//! Pi-hole's own program, `pihole-FTL`, answers the names that the Space asks for. Only the broker
//! in this VM asks it, on the loopback address. Its admin page, API, query log and time server are
//! turned off.
//!
//! The program, the layout of its database and the list of names are downloads with a fixed hash,
//! which are part of the template ([`sealedoff_protocol::KIT_FETCH_DIR`]). The database is made
//! from them at every start, on the root disk that is thrown away, so nothing Pi-hole saw is kept.
//!
//! How it works:
//! 1. [`start`] writes the configuration, makes the database from the list and starts the program.
//! 2. [`resolver`] is what the broker asks. It also applies the names the user allows, and a pause.
//! 3. [`PiHole::known`] and [`answers`] say whether it works. A program that has ended is started
//!    again.
//!
//! Where it fits:
//! - Used by `appliance.rs`. The filter and the resolver are in `crates/netbroker/src/dns`.

use crate::children::{Held, Start};
use crate::sys::signal;
use sealedoff_netbroker::dns::{ask_a, Filter, FilterResolver, ResolvConfResolver};
use sealedoff_protocol::KIT_FETCH_DIR;
use std::fs::{self, File};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::process::{Command, Stdio};
use std::sync::Arc;

/// Pi-hole's configuration folder.
const DIR: &str = "/etc/pihole";
/// Pi-hole's database, with the list of blocked names.
const DB: &str = "/etc/pihole/gravity.db";
/// Where Pi-hole answers. It is a loopback address, so only programs in this VM can ask it.
const SERVER: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 5335);

/// Pi-hole's running program.
pub struct PiHole {
    child: Held,
    /// Whether it is suspended for a check.
    held: bool,
    /// How many names are on its list.
    pub names: u64,
}

/// Returns the path of a download that is part of the template.
fn pinned(name: &str) -> String {
    format!("{KIT_FETCH_DIR}/{name}/{name}")
}

/// Returns the resolver the broker uses: Pi-hole, with `filter` for what the user allowed or
/// paused.
pub fn resolver(filter: Arc<Filter>) -> FilterResolver {
    FilterResolver {
        server: SERVER,
        // Names that skip Pi-hole are asked where Pi-hole itself would ask: at the next step of the
        // path.
        direct: Box::new(ResolvConfResolver::default()),
        filter,
    }
}

/// Runs `pihole-FTL` with `args` until it ends. Returns what it printed.
fn ftl(args: &[&str], stdin: Stdio) -> Result<String, String> {
    let out = Command::new(pinned("pihole-ftl"))
        .args(args)
        .stdin(stdin)
        .run_for_output()
        .map_err(|e| format!("pihole-FTL: {e}"))?;
    if !out.status.success() {
        let said = [out.stderr, out.stdout].concat();
        return Err(format!(
            "pihole-FTL {}: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&said).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Runs an SQL statement on Pi-hole's database. Returns what it printed.
fn sql(text: &str) -> Result<String, String> {
    ftl(&["sqlite3", "-ni", DB, text], Stdio::null())
}

/// Returns the text of `pihole.toml`: answer on the loopback address, ask the next step of the
/// path, and keep nothing.
fn config() -> String {
    format!(
        "# Written by SealedOff at every start.\n\
         [dns]\n\
         upstreams = [\"{}\"]\n\
         port = {}\n\
         interface = \"lo\"\n\
         listeningMode = \"LOCAL\"\n\
         queryLogging = false\n\
         [dns.blocking]\n\
         active = true\n\
         mode = \"NULL\"\n\
         [dns.rateLimit]\n\
         count = 0\n\
         interval = 0\n\
         [resolver]\n\
         resolveIPv4 = false\n\
         resolveIPv6 = false\n\
         networkNames = false\n\
         [database]\n\
         DBimport = false\n\
         maxDBdays = 0\n\
         [database.network]\n\
         parseARPcache = false\n\
         [ntp.ipv4]\n\
         active = false\n\
         [ntp.ipv6]\n\
         active = false\n\
         [ntp.sync]\n\
         active = false\n\
         [webserver]\n\
         port = \"\"\n\
         [misc]\n\
         privacylevel = 3\n",
        sealedoff_netbroker::GATEWAY,
        SERVER.port()
    )
}

/// Starts Pi-hole's resolver in the foreground, as a child of the agent.
fn run() -> Result<Held, String> {
    Command::new(pinned("pihole-ftl"))
        .arg("no-daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .start()
        .map_err(|e| format!("pihole-FTL: {e}"))
}

/// Makes the database from the list in the template, and starts Pi-hole on it. Fails when the list
/// is empty.
pub fn start() -> Result<PiHole, String> {
    let _ = fs::remove_dir_all(DIR);
    for d in [DIR, "/var/log/pihole", "/run"] {
        fs::create_dir_all(d).map_err(|e| format!("{d}: {e}"))?;
    }
    fs::write(format!("{DIR}/pihole.toml"), config()).map_err(|e| e.to_string())?;
    // Make an empty database, and fill it from the list.
    let schema = File::open(pinned("pihole-schema")).map_err(|e| format!("its database: {e}"))?;
    ftl(&["sqlite3", "-ni", DB], schema.into())?;
    sql("INSERT INTO adlist (id, address, comment) VALUES (1, 'file:///list', 'SealedOff')")?;
    ftl(
        &["gravity", "parseList", &pinned("pihole-list"), DB, "1"],
        Stdio::null(),
    )?;
    sql("CREATE INDEX idx_gravity ON gravity (domain, adlist_id)")?;
    let names: u64 = sql("SELECT count(DISTINCT domain) FROM gravity")?
        .trim()
        .parse()
        .map_err(|_| "its list could not be counted".to_string())?;
    // With an empty list Pi-hole would let every name through.
    if names == 0 {
        return Err("its list is empty".into());
    }
    sql(&format!(
        "INSERT OR REPLACE INTO info (property, value) VALUES ('gravity_count', '{names}')"
    ))?;
    let child = run()?;
    eprintln!("sealedoff-agent: Pi-hole starts with {names} names on its list");
    Ok(PiHole {
        child,
        held: false,
        names,
    })
}

/// Returns whether Pi-hole answers, and what to show for it. It is asked its own name, which it
/// answers without asking anybody else. `names` is the number of names on its list.
pub fn answers(names: u64) -> (bool, String) {
    match ask_a(&[SERVER], "pi.hole") {
        Some(_) => (true, format!("{names} names on its list")),
        None => (false, "starting".into()),
    }
}

impl PiHole {
    /// Returns whether Pi-hole runs, and why not, when that is known without asking it.
    ///
    /// `None` means that [`answers`] has to find out. If the program has ended, it is started
    /// again; until it is ready no name is answered.
    pub fn known(&mut self) -> Option<(bool, String)> {
        if self.child.try_wait().ok().flatten().is_some() {
            let log = fs::read_to_string("/var/log/pihole/FTL.log").unwrap_or_default();
            let last = log.lines().last().unwrap_or("").to_string();
            if let Ok(c) = run() {
                self.child = c;
            }
            return Some((false, format!("Pi-hole ended and starts again: {last}")));
        }
        self.held
            .then(|| (false, "held still for a check".to_string()))
    }

    /// Suspends the program, or lets it run again.
    pub fn hold(&mut self, hold: bool) {
        let sig = if hold { libc::SIGSTOP } else { libc::SIGCONT };
        signal(self.child.id() as i32, sig);
        self.held = hold;
    }

    /// Ends the program.
    pub fn stop(&mut self) {
        let _ = self.child.kill();
    }
}
