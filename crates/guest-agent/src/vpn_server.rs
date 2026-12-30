// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs a VPN server for the developer's CLI (`vpn-test`).
//!
//! It serves WireGuard and OpenVPN, with a stand-in for the internet behind them: one DNS answer
//! for every name, and one web page. With it the VPN appliance is tested from end to end, without a
//! provider's account and without anything outside the Mac. It is only in an image with the feature
//! `checks`.
//!
//! Where it fits:
//! - Called by `appliance.rs` for the role `TestVpnServer`. `vpn.rs` is the client's end.

use crate::children::{Held, Start};
use crate::vpn::{run, write_private, RUN};
use std::fs;
use std::process::{Command, Stdio};
use std::time::Duration;

/// The only address of the stand-in for the internet: every name resolves to it, and it serves one
/// page. It is in 198.18.0.0/15, which is reserved for benchmarks. The broker in front lets it
/// through for a name that the Space has asked for.
const TEST_SITE: &str = "198.18.0.1";

/// Starts the WireGuard and OpenVPN servers and the stand-in for the internet. Returns the
/// processes.
///
/// `bundle` holds both configurations: `### wireguard` and the server's `wg setconf` file, then
/// `### openvpn` and its OpenVPN file. Fails when a server ends at once or the DNS does not answer.
pub fn start(bundle: &str) -> Result<Vec<Held>, String> {
    let _ = fs::remove_dir_all(RUN);
    fs::create_dir_all(RUN).map_err(|e| e.to_string())?;
    let (wg, ovpn) = bundle
        .strip_prefix("### wireguard\n")
        .and_then(|r| r.split_once("### openvpn\n"))
        .ok_or("not a test server bundle")?;
    let mut children = Vec::new();
    // WireGuard, whose interface has the stand-in's address.
    let _ = run("ip", &["link", "del", "wg0"]);
    run("ip", &["link", "add", "wg0", "type", "wireguard"])?;
    write_private(&format!("{RUN}/server.conf"), wg)?;
    run("wg", &["setconf", "wg0", &format!("{RUN}/server.conf")])?;
    run(
        "ip",
        &["address", "add", &format!("{TEST_SITE}/24"), "dev", "wg0"],
    )?;
    run("ip", &["link", "set", "up", "dev", "wg0"])?;
    write_private(&format!("{RUN}/server.ovpn"), ovpn)?;
    // OpenVPN.
    children.push(
        Command::new("/usr/sbin/openvpn")
            .args(["--config", &format!("{RUN}/server.ovpn")])
            .stdin(Stdio::null())
            .start()
            .map_err(|e| format!("openvpn: {e}"))?,
    );
    fs::create_dir_all(format!("{RUN}/www")).map_err(|e| e.to_string())?;
    fs::write(
        format!("{RUN}/www/index.html"),
        "SealedOff VPN test server\n",
    )
    .map_err(|e| e.to_string())?;
    // The web page.
    children.push(
        Command::new("/bin/busybox-extras")
            .args(["httpd", "-f", "-p", "80", "-h", &format!("{RUN}/www")])
            .stdin(Stdio::null())
            .start()
            .map_err(|e| format!("httpd: {e}"))?,
    );
    // The DNS server, which gives the same address for every name.
    children.push(
        Command::new("/usr/sbin/dnsmasq")
            .args([
                "-k",
                "--no-resolv",
                "--no-hosts",
                "--bind-dynamic",
                "--user=root",
                "--log-facility=-",
                "--log-queries",
                "--conf-file=/dev/null",
                &format!("--address=/#/{TEST_SITE}"),
            ])
            .stdin(Stdio::null())
            .start()
            .map_err(|e| format!("dnsmasq: {e}"))?,
    );
    // Check a moment later that every server still runs, and that the DNS answers.
    std::thread::sleep(Duration::from_millis(800));
    for (c, name) in children.iter_mut().zip(["openvpn", "httpd", "dnsmasq"]) {
        if let Ok(Some(status)) = c.try_wait() {
            return Err(format!("{name} exited: {status}"));
        }
    }
    let answered = (|| -> Option<bool> {
        let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        sock.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        let q = b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01";
        sock.send_to(q, (TEST_SITE, 53)).ok()?;
        let mut buf = [0u8; 512];
        let n = sock.recv(&mut buf).ok()?;
        Some(n > 12 && buf[3] & 0x0f == 0 && buf[7] > 0)
    })();
    if answered != Some(true) {
        return Err(format!("the stand-in DNS did not answer ({answered:?})"));
    }
    Ok(children)
}
