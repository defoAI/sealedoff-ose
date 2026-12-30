// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The encrypted connection to GitHub.
//!
//! The name is GitHub's and is written here: neither a Space nor the engine can have the key sent to
//! somebody else, even if the connection that was handed over leads there.
//!
//! Where it fits: `bin/sealedoff-git.rs` makes one for each request that the gate lets through.

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{self, Read, Write};
use std::sync::Arc;

/// The only server that a connection is made to.
const GITHUB: &str = "github.com";

/// Makes the connection over `socket` an encrypted one to GitHub, whose certificate has to come from one of
/// `roots`. Nothing is sent before the server has proven its name.
pub fn to_github<S: Read + Write>(
    socket: S,
    roots: &[Vec<u8>],
) -> io::Result<StreamOwned<ClientConnection, S>> {
    let mut store = RootCertStore::empty();
    store.add_parsable_certificates(roots.iter().map(|r| CertificateDer::from(r.as_slice())));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(store)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let name = ServerName::try_from(GITHUB).map_err(io::Error::other)?;
    let mut line = ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
    let mut socket = socket;
    while line.is_handshaking() {
        line.complete_io(&mut socket)?;
    }
    Ok(StreamOwned::new(line, socket))
}
