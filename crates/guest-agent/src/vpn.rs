// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the tunnel of a VPN appliance, with WireGuard or OpenVPN.
//!
//! The Space's connections are made from this VM, and the tunnel is its only route to the internet.
//! Outside the tunnel it reaches the VPN's servers and nothing else, because the engine's broker
//! lets nothing else through. So if the tunnel is down, nothing leaves. Names are resolved through
//! the tunnel too, by the VPN's own DNS.
//!
//! How it works:
//! 1. [`start`] brings the tunnel up from the user's VPN file. The file itself is never given to
//!    WireGuard or OpenVPN: only what was read from it is written into a new one.
//! 2. [`Vpn::state`] says whether the tunnel is up.
//! 3. [`servers`] names the VPN's servers. The Space's connections to them are refused, because
//!    they would go around the tunnel.
//! 4. [`Vpn::hold`] takes the tunnel down for a check, and brings it back.
//!
//! Where it fits:
//! - Used by `appliance.rs`. `vpn_server.rs` is the other end for the self-tests.
//! - `crates/protocol/src/vpn.rs` reads VPN files, and `crates/engine/src/vpnfile.rs` keeps them.

use crate::children::{Held, Start};
use crate::sys::{signal, unix_now};
use sealedoff_protocol::vpn::{parse_ovpn, parse_wg, pushed_dns, wg_setconf, with_addresses};
use sealedoff_protocol::{VpnKind, VpnSetup};
use std::fs;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;

/// The folder for the configuration and the log. It is in memory.
pub(crate) const RUN: &str = "/run/vpn";
/// The gateway of this VM's network card, which is the engine's broker.
const GATEWAY: &str = "10.88.0.1";
/// The resolver that is used through the tunnel when the VPN names none.
const FALLBACK_DNS: &str = "9.9.9.9";

/// A running tunnel.
pub struct Vpn {
    kind: VpnKind,
    /// OpenVPN's process. `None` for WireGuard, which runs in the kernel.
    openvpn: Option<Held>,
    /// The VPN's resolvers.
    dns: Vec<String>,
    /// Whether the tunnel is taken down for a check.
    held: bool,
    /// OpenVPN's last log line that was passed on.
    last_line: String,
}

/// Runs `cmd` until it ends. Returns what it printed, or why it failed.
pub(crate) fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .run_for_output()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd} {}: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Writes `text` to a file that only root may read, because it holds keys or passwords.
pub(crate) fn write_private(path: &str, text: &str) -> Result<(), String> {
    fs::write(path, text).map_err(|e| format!("{path}: {e}"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())
}

/// Writes `/etc/resolv.conf` with the resolvers `dns`, or with [`FALLBACK_DNS`] when there are
/// none.
fn resolv(dns: &[String]) -> Result<(), String> {
    let mut text =
        String::from("# Written by SealedOff: the VPN's resolvers, through the tunnel.\n");
    for d in if dns.is_empty() {
        vec![FALLBACK_DNS.to_string()]
    } else {
        dns.to_vec()
    } {
        text += &format!("nameserver {d}\n");
    }
    fs::write("/etc/resolv.conf", text).map_err(|e| e.to_string())
}

/// Makes the WireGuard interface from the text of a VPN file, and routes everything through it.
/// Returns the VPN's resolvers.
fn start_wireguard(text: &str) -> Result<Vec<String>, String> {
    let f = parse_wg(text)?;
    // Remove an interface left from before. At the first start there is none.
    let _ = run("ip", &["link", "del", "wg0"]);
    run("ip", &["link", "add", "wg0", "type", "wireguard"])?;
    let conf = format!("{RUN}/wg0.conf");
    write_private(&conf, &wg_setconf(&f))?;
    run("wg", &["setconf", "wg0", &conf])?;
    for a in &f.addresses {
        run("ip", &["-4", "address", "add", a, "dev", "wg0"])?;
    }
    let mtu = f.mtu.unwrap_or(1420).to_string();
    run("ip", &["link", "set", "mtu", &mtu, "up", "dev", "wg0"])?;
    // The servers stay reachable by the old route, and everything else goes through the tunnel.
    for p in &f.peers {
        if let Some(e) = &p.endpoint {
            let e: SocketAddrV4 = e
                .parse()
                .map_err(|_| format!("the server {e} is not an address"))?;
            let host = format!("{}/32", e.ip());
            run(
                "ip",
                &["route", "replace", &host, "via", GATEWAY, "dev", "eth0"],
            )?;
        }
    }
    run("ip", &["route", "replace", "default", "dev", "wg0"])?;
    resolv(&f.dns)?;
    Ok(f.dns)
}

/// Returns the seconds since the last handshake with any server. `None` when there has been none.
fn wg_handshake_age() -> Option<u64> {
    let out = run("wg", &["show", "wg0", "latest-handshakes"]).ok()?;
    let now = unix_now();
    out.lines()
        .filter_map(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        .filter(|t| *t > 0)
        .map(|t| now.saturating_sub(t))
        .min()
}

/// Sends a datagram into the tunnel. WireGuard shakes hands only when there is something to send,
/// and this makes it do so now instead of at the first app's connection.
fn kick(dns: &[String]) {
    let to = dns.first().map(String::as_str).unwrap_or(FALLBACK_DNS);
    if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
        let _ = s.send_to(
            b"\x00\x00\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00\x01",
            (to, 53),
        );
    }
}

/// Starts OpenVPN on a configuration written from the user's file.
fn start_openvpn(setup: &VpnSetup) -> Result<Held, String> {
    // OpenVPN gets a new file with what was read from the user's, and may run no scripts:
    // `script-security 1` allows only its own calls of `ip`. The VPN's resolvers appear later in
    // OpenVPN's log ([`pushed_dns`]). Until then names go through the tunnel to the fallback.
    let f = parse_ovpn(&setup.config)?;
    let auth = f.auth;
    let conf = format!("{RUN}/client.ovpn");
    write_private(&conf, &f.config())?;
    resolv(&[])?;
    let log = format!("{RUN}/openvpn.log");
    let mut args = vec![
        "--config".to_string(),
        conf,
        "--dev".into(),
        "tun0".into(),
        "--redirect-gateway".into(),
        "def1".into(),
        "--script-security".into(),
        "1".into(),
        "--pull-filter".into(),
        "ignore".into(),
        "route-ipv6".into(),
        "--pull-filter".into(),
        "ignore".into(),
        "ifconfig-ipv6".into(),
        "--auth-nocache".into(),
        "--log".into(),
        log,
        "--verb".into(),
        "3".into(),
    ];
    if auth {
        let file = format!("{RUN}/auth");
        write_private(&file, &format!("{}\n{}\n", setup.username, setup.password))?;
        args.extend(["--auth-user-pass".to_string(), file]);
    }
    Command::new("/usr/sbin/openvpn")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .start()
        .map_err(|e| format!("openvpn: {e}"))
}

/// Returns whether OpenVPN is connected, and the last line of its log.
///
/// It is connected when the last thing the log says about the connection is that it was completed.
fn openvpn_connected() -> (bool, String) {
    let log = fs::read_to_string(format!("{RUN}/openvpn.log")).unwrap_or_default();
    let mut connected = false;
    let mut last = String::new();
    for l in log.lines() {
        if l.contains("Initialization Sequence Completed") {
            connected = true;
        } else if l.contains("SIGUSR1")
            || l.contains("Restart pause")
            || l.contains("Connection reset")
            || l.contains("Inactivity timeout")
        {
            connected = false;
        }
        if !l.trim().is_empty() {
            last = l.split_whitespace().skip(2).collect::<Vec<_>>().join(" ");
        }
    }
    (connected, last)
}

/// Returns the addresses of the VPN's servers, which this VM reaches outside the tunnel. The
/// Space's connections to them are refused.
pub fn servers(setup: &VpnSetup) -> Result<Vec<Ipv4Addr>, String> {
    // The engine has already replaced every name with an address.
    let (_, servers) = with_addresses(setup.kind, &setup.config, &|_| None)?;
    Ok(servers.into_iter().map(|(a, _)| *a.ip()).collect())
}

/// Brings the tunnel up from the Space's VPN file.
pub fn start(setup: &VpnSetup) -> Result<Vpn, String> {
    let _ = fs::remove_dir_all(RUN);
    fs::create_dir_all(RUN).map_err(|e| e.to_string())?;
    fs::set_permissions(RUN, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    match setup.kind {
        VpnKind::WireGuard => {
            let dns = start_wireguard(&setup.config)?;
            kick(&dns);
            Ok(Vpn {
                kind: setup.kind,
                openvpn: None,
                dns,
                held: false,
                last_line: String::new(),
            })
        }
        VpnKind::OpenVpn => Ok(Vpn {
            kind: setup.kind,
            openvpn: Some(start_openvpn(setup)?),
            dns: Vec::new(),
            held: false,
            last_line: String::new(),
        }),
    }
}

impl Vpn {
    /// Returns whether the tunnel is up now, and what to show for it under *Advanced*.
    ///
    /// When a WireGuard tunnel has no recent handshake, this also tries to cause one. When OpenVPN
    /// has connected, this also takes over the VPN's resolvers.
    pub fn state(&mut self) -> (bool, String) {
        if self.held {
            return (false, "held still for a check".into());
        }
        match self.kind {
            VpnKind::WireGuard => match wg_handshake_age() {
                // WireGuard renews its keys every two minutes while it is used. Three minutes
                // without a handshake mean that the tunnel is down.
                Some(age) if age < 180 => (true, format!("WireGuard · handshake {age} s ago")),
                Some(age) => {
                    kick(&self.dns);
                    (false, format!("WireGuard · no handshake for {age} s"))
                }
                None => {
                    kick(&self.dns);
                    (false, "WireGuard · waiting for the server".into())
                }
            },
            VpnKind::OpenVpn => {
                if let Some(c) = self.openvpn.as_mut() {
                    if c.try_wait().ok().flatten().is_some() {
                        return (
                            false,
                            format!("OpenVPN stopped · {}", openvpn_connected().1),
                        );
                    }
                }
                let (up, last) = openvpn_connected();
                if up {
                    let log = fs::read_to_string(format!("{RUN}/openvpn.log")).unwrap_or_default();
                    let dns = pushed_dns(&log);
                    if dns != self.dns {
                        // If this fails, names still go to the fallback, through the tunnel all the
                        // same.
                        let _ = resolv(&dns);
                        self.dns = dns;
                    }
                }
                // OpenVPN's last line also goes to the appliance's console, because its log stays
                // in this VM.
                if last != self.last_line {
                    eprintln!("sealedoff-agent: openvpn: {last}");
                    self.last_line = last.clone();
                }
                (
                    up,
                    if up {
                        "OpenVPN · connected".to_string()
                    } else {
                        format!("OpenVPN · {last}")
                    },
                )
            }
        }
    }

    /// Takes the tunnel down (`true`), or brings it back.
    pub fn hold(&mut self, hold: bool) {
        match self.kind {
            VpnKind::WireGuard => {
                // A failure is not reported here. The check that follows looks at the traffic
                // itself, and finds a tunnel that did not go down or come back.
                if hold {
                    let _ = run("ip", &["link", "set", "wg0", "down"]);
                } else {
                    let _ = run("ip", &["link", "set", "wg0", "up"]);
                    // The routes were removed with the interface.
                    let _ = run("ip", &["route", "replace", "default", "dev", "wg0"]);
                    kick(&self.dns);
                }
            }
            VpnKind::OpenVpn => {
                if let Some(c) = &self.openvpn {
                    let sig = if hold { libc::SIGSTOP } else { libc::SIGCONT };
                    signal(c.id() as i32, sig);
                }
            }
        }
        self.held = hold;
        if !hold {
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Ends OpenVPN and waits for it. WireGuard needs no ending.
    pub fn stop(&mut self) {
        if let Some(c) = self.openvpn.as_mut() {
            signal(c.id() as i32, libc::SIGCONT);
            signal(c.id() as i32, libc::SIGTERM);
            let _ = c.wait();
        }
    }
}
