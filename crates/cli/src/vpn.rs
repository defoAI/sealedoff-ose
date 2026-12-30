// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the VPN appliance against a VPN server on this Mac: the command `vpn-test`.
//!
//! The server is a small VM with WireGuard, OpenVPN and a stand-in for the internet, so the test
//! needs no VPN account. The client's file names the server at 198.51.100.7, an address reserved
//! for documentation, and the engine sends what goes there to the test server.
//!
//! Where it fits:
//! - `main.rs` calls [`vpn_test`].
//! - The engine boots the server and redirects the address
//!   (`crates/engine/src/appliances/test_server.rs`).
//! - Following the checks and reading the Mac's sockets is done with functions from `network.rs`.

use crate::guest::{session, try_probe};
use crate::network::{connected_to, follow_checks};
use crate::{Args, Done, Error};
use sealedoff_engine::SpaceManager;

/// Sends a Space through a VPN to the test server and checks that nothing goes another way:
/// `vpn-test <space> [wireguard|openvpn]`.
///
/// The keys and certificates are new at every run. All the engine's network checks must pass. Then
/// a website is fetched from inside the Space, and macOS (`lsof`) must show that this process is
/// connected to the test server only.
pub fn vpn_test(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_engine::appliances::{ApplianceKind, Internet, NetState};
    use sealedoff_protocol::{Probe, VpnKind, VpnSetup};
    let id = args.space()?.to_string();
    let kind = match args.word(2).unwrap_or("wireguard") {
        "wireguard" => VpnKind::WireGuard,
        "openvpn" => VpnKind::OpenVpn,
        k => return Err(format!("wireguard or openvpn, not {k}").into()),
    };
    // The server starts first, and the address in the client's file is redirected to it.
    let (server_bundle, client) = vpn_test_files(kind)?;
    let srv = m.start_vpn_test_server(server_bundle)?;
    println!(
        "test server up: wireguard {}, openvpn {}",
        srv.wireguard, srv.openvpn
    );
    let fake = std::net::Ipv4Addr::new(198, 51, 100, 7);
    let mut map = std::collections::HashMap::new();
    map.insert(std::net::SocketAddrV4::new(fake, 51820), srv.wireguard);
    map.insert(std::net::SocketAddrV4::new(fake, 1194), srv.openvpn);
    m.set_vpn_test_map(map);
    // The Space gets the client's file, as if the user had chosen it.
    let info = m.set_vpn(
        &id,
        VpnSetup {
            kind,
            config: client,
            username: String::new(),
            password: String::new(),
        },
    )?;
    println!("{id}'s VPN: {} via {}", info.kind, info.servers.join(", "));
    // A Pi-hole that the Space already goes through stays in front of the VPN.
    let mut chain = vec![ApplianceKind::Vpn];
    if m.space(&id)
        .is_some_and(|r| r.internet.appliances().contains(&ApplianceKind::PiHole))
    {
        chain.insert(0, ApplianceKind::PiHole);
    }
    m.set_internet(&id, Internet::Through(chain))?;
    m.start(&id)?;
    let st = follow_checks(m, &id, 400);
    if st.state != NetState::On {
        m.lock(&id)?;
        return Err("the VPN's checks did not pass".into());
    }
    // The last check does not rest on the engine's own: a website must answer inside the Space,
    // which is the server's stand-in for it, and the Mac may be connected to nothing but the test
    // server.
    let probe = Probe::Http {
        name: "example.com".into(),
        secs: 20,
    };
    let (ok, detail) = try_probe(&mut session(m, &id)?, probe)?;
    let remote = connected_to(&["-iUDP", "-iTCP"])?;
    println!(
        "example.com through the VPN: {ok} ({detail}); the Mac's connected sockets: {remote:?}"
    );
    let ours = [srv.wireguard.to_string(), srv.openvpn.to_string()];
    let elsewhere: Vec<&String> = remote.iter().filter(|r| !ours.contains(r)).collect();
    m.lock(&id)?;
    drop(srv);
    if !ok || !elsewhere.is_empty() {
        return Err(format!(
            "a website did not answer, or the Mac connected elsewhere: {elsewhere:?}"
        )
        .into());
    }
    println!("all good");
    Ok(())
}

/// Returns `b` in standard Base64 with padding, which is how WireGuard writes keys.
fn b64(b: &[u8]) -> String {
    /// The 64 characters of Base64, each at the place of its value.
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Makes the files for one run. Returns the test server's files as one text, and the client's file
/// for `kind`.
///
/// WireGuard gets new keys. OpenVPN gets a new certificate authority with a certificate each for
/// the server and the client, made with the Mac's `openssl`.
fn vpn_test_files(kind: sealedoff_protocol::VpnKind) -> Result<(String, String), Error> {
    // WireGuard: a pair of keys for each side.
    let key = || -> Result<(String, String), Error> {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).map_err(|e| e.to_string())?;
        let s = x25519_dalek::StaticSecret::from(b);
        let p = x25519_dalek::PublicKey::from(&s);
        Ok((b64(s.as_bytes()), b64(p.as_bytes())))
    };
    let (server_priv, server_pub) = key()?;
    let (client_priv, client_pub) = key()?;
    let wg_server = format!(
        "[Interface]\nPrivateKey = {server_priv}\nListenPort = 51820\n\n[Peer]\nPublicKey = {client_pub}\nAllowedIPs = 198.18.0.2/32\n"
    );
    let wg_client = format!(
        "[Interface]\nPrivateKey = {client_priv}\nAddress = 198.18.0.2/32\nDNS = 198.18.0.1\n\n[Peer]\nPublicKey = {server_pub}\nAllowedIPs = 0.0.0.0/0\nEndpoint = 198.51.100.7:51820\n"
    );
    // OpenVPN: the certificates are made in a folder of their own, which is removed once they are
    // read.
    let dir = std::env::temp_dir().join(format!("sealedoff-vpn-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let ssl = |args: &[&str]| -> Done {
        let o = std::process::Command::new("/usr/bin/openssl")
            .args(args)
            .current_dir(&dir)
            .output()?;
        if !o.status.success() {
            return Err(format!(
                "openssl {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&o.stderr)
            )
            .into());
        }
        Ok(())
    };
    // The certificate authority.
    ssl(&[
        "ecparam",
        "-name",
        "prime256v1",
        "-genkey",
        "-noout",
        "-out",
        "ca.key",
    ])?;
    std::fs::write(
        dir.join("ca.ext"),
        "[v3_ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n",
    )?;
    ssl(&[
        "req", "-new", "-x509", "-sha256", "-key", "ca.key", "-out", "ca.crt", "-days", "2", "-subj", "/CN=sealedoff-test-ca",
        "-config", "/dev/null", "-extensions", "v3_ca", "-extfile", "ca.ext",
    ])
    .or_else(|_| {
        // LibreSSL, which is what macOS has, takes the extensions from a configuration file
        // instead.
        std::fs::write(dir.join("ca.cnf"), "[req]\ndistinguished_name=dn\nx509_extensions=v3_ca\n[dn]\n[v3_ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n")?;
        ssl(&["req", "-new", "-x509", "-sha256", "-key", "ca.key", "-out", "ca.crt", "-days", "2", "-subj", "/CN=sealedoff-test-ca", "-config", "ca.cnf"])
    })?;
    // A key and a certificate for each side, each good for its own role only.
    for (who, usage) in [("server", "serverAuth"), ("client", "clientAuth")] {
        ssl(&[
            "ecparam",
            "-name",
            "prime256v1",
            "-genkey",
            "-noout",
            "-out",
            &format!("{who}.key"),
        ])?;
        ssl(&[
            "req",
            "-new",
            "-key",
            &format!("{who}.key"),
            "-out",
            &format!("{who}.csr"),
            "-subj",
            &format!("/CN={who}"),
        ])?;
        std::fs::write(
            dir.join(format!("{who}.ext")),
            format!("basicConstraints=CA:FALSE\nextendedKeyUsage={usage}\nkeyUsage=critical,digitalSignature,keyAgreement\nauthorityKeyIdentifier=keyid\nsubjectKeyIdentifier=hash\n"),
        )?;
        ssl(&[
            "x509",
            "-req",
            "-sha256",
            "-in",
            &format!("{who}.csr"),
            "-CA",
            "ca.crt",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-out",
            &format!("{who}.crt"),
            "-days",
            "2",
            "-extfile",
            &format!("{who}.ext"),
        ])?;
    }
    let read = |f: &str| std::fs::read_to_string(dir.join(f));
    let (ca, scrt, skey, ccrt, ckey) = (
        read("ca.crt")?,
        read("server.crt")?,
        read("server.key")?,
        read("client.crt")?,
        read("client.key")?,
    );
    // The folder holds only keys of a test server that ends with this command, so a failure to
    // remove it is ignored.
    let _ = std::fs::remove_dir_all(&dir);
    let ov_server = format!(
        "port 1194\nproto udp\ndev tun\ntopology subnet\nserver 198.18.1.0 255.255.255.0\npush \"dhcp-option DNS 198.18.0.1\"\nkeepalive 10 60\ndh none\nverb 3\n<ca>\n{ca}</ca>\n<cert>\n{scrt}</cert>\n<key>\n{skey}</key>\n"
    );
    let ov_client = format!(
        "client\ndev tun\nproto udp\nremote 198.51.100.7 1194\nnobind\nremote-cert-tls server\nverb 3\n<ca>\n{ca}</ca>\n<cert>\n{ccrt}</cert>\n<key>\n{ckey}</key>\n"
    );
    let bundle = format!("### wireguard\n{wg_server}### openvpn\n{ov_server}");
    let client = match kind {
        sealedoff_protocol::VpnKind::WireGuard => wg_client,
        sealedoff_protocol::VpnKind::OpenVpn => ov_client,
    };
    Ok((bundle, client))
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_is_the_standard_one() {
        assert_eq!(super::b64(b""), "");
        assert_eq!(super::b64(b"f"), "Zg==");
        assert_eq!(super::b64(b"fo"), "Zm8=");
        assert_eq!(super::b64(b"foo"), "Zm9v");
        assert_eq!(super::b64(&[0xff; 32]).len(), 44);
    }
}
